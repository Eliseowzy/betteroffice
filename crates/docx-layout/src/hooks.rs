//! Feature seams the placement walk calls for per-block pagination decisions.
//!
//! Break policy, keep-with-next, section breaks and column balancing delegate
//! to their owning modules; table placement lives here because it is driven
//! entirely by paginator state. Every entry point returns a `Result` so a
//! feature the engine cannot paginate surfaces `LayoutError::Unsupported` to
//! the caller rather than producing wrong geometry.

use crate::LayoutError;
use crate::cell_layout::table_compat_x_adjust;
use crate::float_plan::{
    self, ContinuationRule, FloatInputs, FloatPlan, FullWidthBand, InlineTableBox, Limit,
    VertAnchor,
};
use crate::page_flow::Paginator;
use crate::prescan::SectionLayoutConfig;
use crate::table_row_break::{
    RowBreaks, first_table_fragment_height, minimum_row_slice, snap_row_break,
};
use crate::types::{
    Fragment, LayoutBlock, MeasuredBlock, SectionBreakBlock, SectionBreakType, TableBlock,
    TableExtent, TableFragment, TableRow, WordLayoutEra,
};
use crate::{break_policy, column_balancing, keep_together, section_breaks};

fn unsupported(feature: &str) -> LayoutError {
    LayoutError::Unsupported(feature.to_string())
}

// the scan types live with their producer; re-exported so the spine's
// `prescan`/`place` keep importing them from the hooks seam
pub use crate::keep_together::{KeepWithNextGroup, KeepWithNextScan};

pub fn breaks_before_block(
    block: &LayoutBlock,
) -> Result<Option<break_policy::AuthoredBreak>, LayoutError> {
    Ok(break_policy::breaks_before_block(block))
}

pub fn analyze_keep_with_next(measured: &[MeasuredBlock]) -> Result<KeepWithNextScan, LayoutError> {
    Ok(keep_together::analyze_keep_with_next(measured))
}

pub fn measure_keep_with_next_group(
    group: &KeepWithNextGroup,
    measured: &[MeasuredBlock],
) -> Result<f64, LayoutError> {
    Ok(keep_together::measure_keep_with_next_group(group, measured))
}

pub fn measure_keep_with_next_group_at(
    group: &KeepWithNextGroup,
    measured: &[MeasuredBlock],
    leading: impl Fn(f64) -> f64,
    deferred: f64,
    capacity: f64,
) -> Result<f64, LayoutError> {
    Ok(keep_together::measure_keep_with_next_group_at(
        group, measured, leading, deferred, capacity,
    ))
}

pub fn keep_with_next_group_must_advance(
    group_height: f64,
    available_height: f64,
    page_content_height: f64,
    page_has_content: bool,
) -> Result<bool, LayoutError> {
    Ok(break_policy::keep_with_next_group_must_advance(
        break_policy::KeepWithNextFit {
            group_height,
            available_height,
            page_content_height,
            page_has_content,
        },
    ))
}

pub fn keep_with_next_group_must_advance_from(
    group_height: f64,
    fresh_page_height: f64,
    available_height: f64,
    page_content_height: f64,
    page_has_content: bool,
) -> Result<bool, LayoutError> {
    Ok(break_policy::keep_with_next_group_must_advance_from(
        break_policy::KeepWithNextFit {
            group_height,
            available_height,
            page_content_height,
            page_has_content,
        },
        fresh_page_height,
    ))
}

pub fn handle_section_break(
    block: &SectionBreakBlock,
    paginator: &mut Paginator,
    next_section_config: &SectionLayoutConfig,
    next_section_type: Option<SectionBreakType>,
    parity_restart: Option<u64>,
) -> Result<bool, LayoutError> {
    section_breaks::handle_section_break(
        block,
        paginator,
        next_section_config,
        next_section_type,
        parity_restart,
    )
}

pub fn balance_terminal_continuous_text_columns(
    measured: &[MeasuredBlock],
    paginator: &mut Paginator,
    start: usize,
    end: usize,
) -> Result<(), LayoutError> {
    column_balancing::balance_terminal_continuous_text_columns(measured, paginator, start, end);
    Ok(())
}

pub(crate) fn balance_terminal_continuous_text_columns_with_marks(
    measured: &[MeasuredBlock],
    paginator: &mut Paginator,
    start: usize,
    end: usize,
    section_marks: &[bool],
) -> Result<(), LayoutError> {
    column_balancing::balance_terminal_continuous_text_columns_with_marks(
        measured,
        paginator,
        start,
        end,
        section_marks,
    );
    Ok(())
}

/// The boundary band a page break redraws at a cut through `row`.
fn row_cut_band(measure: &TableExtent, row: usize) -> f64 {
    measure
        .rows
        .get(row)
        .into_iter()
        .flat_map(|row| row.cells.iter())
        .filter_map(|cell| cell.top_band)
        .fold(0.0, f64::max)
}

fn continuation_padding(block: &TableBlock, row: usize, above: bool) -> f64 {
    block
        .rows
        .get(row)
        .into_iter()
        .flat_map(|row| &row.cells)
        .filter_map(|cell| cell.padding.as_ref())
        .map(|padding| if above { padding.top } else { padding.bottom })
        .fold(0.0, f64::max)
}

/// The band closing `row` from below when a fragment ends with it.
fn trailing_band(measure: &TableExtent, row: usize) -> f64 {
    if row + 1 < measure.rows.len() {
        row_cut_band(measure, row + 1)
    } else {
        measure.bottom_band.unwrap_or(0.0)
    }
}

fn floating_fragment_height(
    block: &TableBlock,
    measure: &TableExtent,
    breaks: &RowBreaks<'_>,
    available: f64,
) -> f64 {
    let mut used = 0.0;
    for (r, row) in measure.rows.iter().enumerate() {
        if used + row.height + trailing_band(measure, r) <= available {
            used += row.height;
            continue;
        }
        let band = row_cut_band(measure, r).max(continuation_padding(block, r, false));
        if block
            .rows
            .get(r)
            .is_none_or(|row| row.cant_split != Some(true))
        {
            used += snap_row_break(&breaks.kept, r, 0.0, available - used - band);
        }
        return used + band;
    }
    measure.total_height
}

/// Length of the leading run of `w:tblHeader` rows, the band that repeats on
/// continuation fragments. Header rows after a non-header row do not count.
fn tally_header_rows(block: &TableBlock) -> usize {
    let mut count = 0usize;
    for row in &block.rows {
        if row.is_header.unwrap_or(false) {
            count += 1;
        } else {
            break;
        }
    }
    count
}

/// Vertical cost a continuation fragment pays to repeat the header band.
fn get_header_rows_height(measure: &TableExtent, header_row_count: usize) -> f64 {
    let mut height = 0.0f64;
    let mut i = 0usize;
    while i < header_row_count && i < measure.rows.len() {
        height += measure.rows[i].height;
        i += 1;
    }
    height
}

pub(crate) fn row_keeps_next(row: &TableRow) -> bool {
    row.cells.first().is_some_and(|cell| {
        matches!(cell.blocks.last(), Some(LayoutBlock::Paragraph(paragraph))
            if paragraph.attrs.as_ref().and_then(|attrs| attrs.keep_next) == Some(true))
    })
}

fn row_has_visible_content(row: &TableRow) -> bool {
    row.cells.iter().flat_map(|cell| &cell.blocks).any(|block| {
        !matches!(block, LayoutBlock::Paragraph(p)
            if p.runs.is_empty()
                && p.attrs.as_ref().and_then(|a| a.suppress_empty_paragraph_height) == Some(true))
    })
}

/// Per row that starts a keep-with-next row chain (a row whose first cell
/// ends in a keepNext paragraph, as Word decides a row's keep with next,
/// not inside a longer chain): the height of the chain's rows and the row
/// that follows it.
pub(crate) fn row_keep_chains(
    block: &TableBlock,
    measure: &TableExtent,
) -> Vec<Option<(f64, usize)>> {
    let rows = measure.rows.len();
    let keeps_next =
        |index: usize| index + 1 < rows && block.rows.get(index).is_some_and(row_keeps_next);
    let mut chains = vec![None; rows];
    let mut index = 0;
    while index < rows {
        if !keeps_next(index) {
            index += 1;
            continue;
        }
        let head = index;
        let mut height = 0.0;
        while keeps_next(index) {
            height += measure.rows[index].height;
            index += 1;
        }
        chains[head] = Some((height, index));
        index += 1;
    }
    chains
}

/// The height a keep-with-next row chain keeps on one page in a column
/// `capacity` tall: its rows and the smallest slice of the row after it, as
/// Word keeps a row with the next row's start, or that whole row when its
/// paragraph rules leave no break in such a column. Where every-cell starts
/// apply, the start of a row from `body_row` on is measured in a column
/// `body_capacity` tall.
pub(crate) fn row_keep_height(
    chain: Option<(f64, usize)>,
    block: &TableBlock,
    measure: &TableExtent,
    breaks: &RowBreaks,
    capacity: f64,
    body_row: usize,
    body_capacity: f64,
    limited_by_float: bool,
) -> f64 {
    let Some((rows, follower)) = chain else {
        return 0.0;
    };
    let mut slice = minimum_row_slice(block, measure, &breaks.kept, follower, 0.0);
    if !limited_by_float {
        slice = slice.min(
            breaks
                .first_cell_slice(
                    follower,
                    0.0,
                    if follower >= body_row && breaks.every_cell_starts() {
                        body_capacity
                    } else {
                        capacity
                    },
                )
                .unwrap_or(slice),
        );
    }
    rows + if slice <= capacity {
        slice
    } else {
        measure.rows[follower].height
    }
}

/// Fits `height` at the cursor and reports whether that moved it. A retry that
/// leaves the cursor in place (rounding can make a height that failed the
/// caller's check pass `ensure_fits`) places there instead of looping.
fn fit_moved_cursor(paginator: &mut Paginator, height: f64) -> bool {
    let before = paginator.get_current();
    let (column, pen_y) = {
        let state = paginator.state(before);
        (state.column_index, state.pen_y)
    };
    let after = paginator.ensure_fits(height);
    let state = paginator.state(after);
    after != before || state.column_index != column || state.pen_y > pen_y
}

/// Places an in-flow table, emitting one fragment per page or column it spans.
///
/// The cursor is `(row_index, consumed)`, where `consumed` is how many pixels
/// of `row_index` a previous fragment already placed. Rows go in order; a row
/// that overruns the remaining space breaks at the deepest whole-line boundary
/// that fits (Word's "allow row to break across pages"), which keeps the row's
/// other columns on the page where they start and lets a tall vertically merged
/// cell flow across the boundary. `w:cantSplit` rows (§17.4.6) break only when
/// taller than a fresh column's body room. `w:trHeight w:hRule="exact"`
/// rows are likewise atomic: their break geometry offers only the full-height
/// boundary, so the whole row moves to the next page rather than slicing
/// mid-row. A fresh fragment where not one line fits places the row's remainder
/// with overflow instead of looping.
///
/// A continuation fragment repeats the leading header band, but only when the
/// band plus the smallest legal body slice still fits the column; otherwise it
/// pays no header overhead. Deferred spacing from the preceding block is
/// consumed by the first fragment only.
pub fn layout_table(
    block: &TableBlock,
    measure: &TableExtent,
    paginator: &mut Paginator,
    prior: &[MeasuredBlock],
    kept_with_previous: bool,
) -> Result<(), LayoutError> {
    layout_table_with_position_and_limit(
        block,
        measure,
        paginator,
        None,
        RowBreaks::new(block, measure),
        Limit::TextBottom,
        ContinuationRule::SplitMidRow,
        prior,
        kept_with_previous,
    )
}

pub(crate) fn layout_table_with_position(
    block: &TableBlock,
    measure: &TableExtent,
    paginator: &mut Paginator,
    floating_x: Option<f64>,
    kept_with_previous: bool,
) -> Result<(), LayoutError> {
    layout_table_with_position_and_limit(
        block,
        measure,
        paginator,
        floating_x,
        RowBreaks::new(block, measure),
        Limit::TextBottom,
        ContinuationRule::SplitMidRow,
        &[],
        kept_with_previous,
    )
}

/// Lays a table's rows out as fragments. `first_limit` is where the first
/// fragment stops; `continuation` controls whether later fragments break a row
/// mid-content or move it whole.
fn layout_table_with_position_and_limit(
    block: &TableBlock,
    measure: &TableExtent,
    paginator: &mut Paginator,
    floating_x: Option<f64>,
    breaks: RowBreaks<'_>,
    first_limit: Limit,
    continuation: ContinuationRule,
    prior: &[MeasuredBlock],
    kept_with_previous: bool,
) -> Result<(), LayoutError> {
    let rows = &measure.rows;
    if rows.is_empty() {
        return Ok(());
    }

    let header_row_count = tally_header_rows(block);
    let header_rows_height = get_header_rows_height(measure, header_row_count);
    let first_fragment_height = first_table_fragment_height(block, measure, &breaks.kept);
    let keep_chains = row_keep_chains(block, measure);
    let split_band = |row, above| {
        let band = row_cut_band(measure, row);
        if breaks.split_minimum(row).is_some() {
            band
        } else {
            band.max(continuation_padding(block, row, above))
        }
    };
    let visible_body_row = |index: usize, height: f64| {
        index >= header_row_count
            && height > 0.0
            && block.rows.get(index).is_some_and(row_has_visible_content)
    };

    let mut row_index = 0usize;
    let mut consumed = 0.0f64; // px of rows[row_index] already placed on a previous fragment
    let mut cell_tops: Option<Vec<f64>> = None;
    let mut extended_limits: Vec<(usize, f64)> = Vec::new();
    let mut deadline_extended = false;
    let mut keep_start_whole = false;

    let mut offset_applied = false;
    'rows: while row_index < rows.len() {
        breaks.set_every_cell_starts(
            !paginator.has_float_bands() && !paginator.next_page_may_be_shorter(),
        );
        let state_idx = paginator.get_current();
        let state = paginator.state(state_idx);
        // A tall text-relative float can start in the upper margin if
        // its first row flows to a fresh column. Apply an on-sheet offset
        // at most once, and never move a continuation up into the margin.
        if !offset_applied
            && row_index == 0
            && consumed == 0.0
            && floating_x.is_some()
            && state.pen_y == state.content_top
            && let Some(position) = block.floating.as_ref()
            && position.vert_anchor.as_deref().unwrap_or("text") == "text"
            && let Some(offset) = position.tblp_y.filter(|offset| *offset < 0.0)
            && state.pen_y + offset >= 0.0
        {
            offset_applied = true;
            paginator.set_pen_y(state_idx, state.pen_y + offset);
        }
        if !deadline_extended
            && let Limit::LegacyDeadline(limit) = first_limit
            && row_index == 0
            && consumed == 0.0
        {
            deadline_extended = true;
            if paginator.state(state_idx).content_limit != limit {
                extended_limits.push((state_idx, paginator.state(state_idx).content_limit));
                paginator.set_content_limit(state_idx, limit);
            }
        }
        let available_height = paginator.get_available_height();
        let limited_by_float = available_height
            < paginator.state(state_idx).content_limit - paginator.state(state_idx).pen_y;
        let is_first_fragment = row_index == 0 && consumed == 0.0;
        // The tallest stretch a fresh column offers between float bands.
        let column_capacity = paginator.get_column_capacity();
        let body_capacity = if header_row_count > 0 && header_rows_height <= column_capacity {
            column_capacity - header_rows_height
        } else {
            column_capacity
        };
        let row_remaining_at_start = cell_tops
            .as_deref()
            .map_or(rows[row_index].height - consumed, |tops| {
                breaks.cell_remaining(row_index, tops)
            });
        let row_cant_split = std::mem::take(&mut keep_start_whole)
            || block
                .rows
                .get(row_index)
                .is_some_and(|row| row.cant_split == Some(true));
        // An exact-height row is atomic (its break geometry holds only the
        // full-height boundary), so like `cantSplit` it must move whole to the
        // next page when it fits there but not in the remaining space. A row
        // taller than the whole column still progresses: `ensure_fits`
        // advances at most once for oversized heights and the fresh-fragment
        // overflow guard below then places it rather than looping.
        let row_is_exact = block
            .rows
            .get(row_index)
            .is_some_and(|row| row.is_exact_height());
        if (row_cant_split || row_is_exact)
            && consumed == 0.0
            && row_remaining_at_start > available_height
            && paginator.state(state_idx).pen_y != paginator.state(state_idx).content_top
            && fit_moved_cursor(paginator, row_remaining_at_start)
        {
            continue;
        }

        // Only the first fragment consumes deferred spacing.
        let pending_spacing = if is_first_fragment {
            paginator.state(state_idx).deferred_spacing
        } else {
            0.0
        };
        // Without cantSplit, a first body row whose paragraph rules leave no break
        // below the header band starts with the band at its first line, as main does.
        let first_body_kept_oversized = is_first_fragment
            && header_row_count > 0
            && header_row_count < rows.len()
            && !block
                .rows
                .get(header_row_count)
                .is_some_and(|row| row.cant_split.unwrap_or(false))
            && breaks.kept_oversized(header_row_count, 0.0, body_capacity);
        let header_budget = available_height - pending_spacing - header_rows_height;
        let cell_header_slice = if is_first_fragment && header_row_count > 0 && !limited_by_float {
            breaks
                .cell_slice(
                    header_row_count,
                    0.0,
                    None,
                    header_budget,
                    snap_row_break(&breaks.kept, header_row_count, 0.0, header_budget),
                    false,
                    body_capacity,
                )
                .filter(|slice| {
                    !slice.starved
                        || breaks
                            .every_cell_start(header_row_count, 0.0, body_capacity)
                            .is_none()
                })
        } else {
            None
        };
        let shared_start_height = if first_body_kept_oversized {
            header_rows_height + breaks.fresh_slice(header_row_count, 0.0, body_capacity)
        } else if first_fragment_height <= column_capacity {
            first_fragment_height
        } else {
            header_rows_height
        };
        // The per-cell start only replaces a shared start that would move the table,
        // and still holds every keep-with-next chain the row loop would hold.
        let header_start_height = match cell_header_slice {
            Some(slice) if shared_start_height + pending_spacing > available_height => {
                let tops: Vec<_> = slice.clips.iter().map(|clip| clip.top).collect();
                let mut height = header_rows_height
                    + breaks.cell_fresh_slice(header_row_count, &tops, body_capacity);
                let mut top = 0.0;
                for (index, chain) in keep_chains.iter().enumerate().take(header_row_count + 1) {
                    let room = if index >= header_row_count {
                        body_capacity
                    } else {
                        column_capacity
                    };
                    let keep = row_keep_height(
                        *chain,
                        block,
                        measure,
                        &breaks,
                        room,
                        header_row_count,
                        body_capacity,
                        limited_by_float,
                    );
                    if keep > 0.0 && keep <= room {
                        height = height.max(top + keep);
                    }
                    top += rows[index].height;
                }
                height
            }
            _ => shared_start_height,
        };
        if is_first_fragment
            && header_row_count > 0
            && (header_start_height <= column_capacity || first_body_kept_oversized)
            && header_start_height + pending_spacing > available_height
            && paginator.state(state_idx).pen_y != paginator.state(state_idx).content_top
            && fit_moved_cursor(paginator, header_start_height + pending_spacing)
        {
            continue;
        }
        let mut minimum_body_slice = cell_tops.as_deref().map_or_else(
            || breaks.fresh_slice(row_index, consumed, body_capacity),
            |tops| breaks.cell_fresh_slice(row_index, tops, body_capacity),
        );
        if !is_first_fragment
            && cell_tops.is_none()
            && !limited_by_float
            && header_row_count > 0
            && let Some(slice) = breaks.cell_slice(
                row_index,
                consumed,
                None,
                header_budget,
                snap_row_break(&breaks.kept, row_index, consumed, header_budget),
                false,
                body_capacity,
            )
        {
            let tops: Vec<_> = slice.clips.iter().map(|clip| clip.top).collect();
            minimum_body_slice = breaks.cell_fresh_slice(row_index, &tops, body_capacity);
        }
        let header_overhead = if !is_first_fragment
            && row_index >= header_row_count
            && header_row_count > 0
            && header_rows_height + minimum_body_slice.max(0.0) <= column_capacity
        {
            header_rows_height
        } else {
            0.0
        };
        let resume_band = if consumed > 0.0 {
            // At a mid-row page break, reapply the cell's top padding. A
            // new outer border also occupies this band below a bare edge.
            let row_band = split_band(row_index, true);
            if header_overhead > 0.0 {
                row_band
            } else {
                row_band.max(row_cut_band(measure, 0))
            }
        } else {
            0.0
        };
        let available_height = available_height - pending_spacing - header_overhead - resume_band;

        let start_row = row_index;
        let clip_top = consumed;
        let mut used = 0.0f64;
        let mut visible_body = false;
        let mut cur = row_index;
        // Px of `cur` already placed on a previous fragment. Only the first row of
        // this fragment can carry one (the rest start at 0); `cur == row_end` holds
        // at the top of every iteration.
        let first_row_offset = consumed;
        let mut row_end = row_index; // exclusive
        let mut clip_bottom: Option<f64> = None;
        let mut last_row_partial = false;
        let mut moved_for_minimum = false;
        let mut cell_clips = Vec::new();
        let mut next_cell_tops = None;

        while cur < rows.len() {
            // a fresh column repeats the header band above a first fragment's body
            let chain_room = if is_first_fragment && cur >= header_row_count {
                body_capacity
            } else {
                column_capacity - header_overhead
            };
            let keep_height = row_keep_height(
                keep_chains[cur],
                block,
                measure,
                &breaks,
                chain_room,
                if is_first_fragment {
                    header_row_count
                } else {
                    0
                },
                if is_first_fragment {
                    body_capacity
                } else {
                    chain_room
                },
                limited_by_float,
            );
            if (cur > start_row || consumed == 0.0)
                && keep_height > available_height - used
                && keep_height <= chain_room
            {
                if cur > start_row {
                    break;
                }
                if paginator.state(state_idx).pen_y != paginator.state(state_idx).content_top
                    && fit_moved_cursor(paginator, keep_height + header_overhead + pending_spacing)
                {
                    continue 'rows;
                }
            }
            let row_height = rows[cur].height;
            let start_off = if cur == start_row {
                first_row_offset
            } else {
                0.0
            };
            let active_tops = if cur == start_row {
                cell_tops.as_deref()
            } else {
                None
            };
            let remaining = active_tops.map_or(row_height - start_off, |tops| {
                breaks.cell_remaining(cur, tops)
            });

            let minimum = block
                .rows
                .get(cur)
                .filter(|row| {
                    floating_x.is_some()
                        && !row.is_exact_height()
                        && row.height_rule.as_deref() != Some("auto")
                })
                .and_then(|row| row.height)
                .filter(|h| h.is_finite() && *h > 0.);
            // A continued row has to satisfy its minimum on the new page
            // as well. Keep its content origin at the cut.
            let height = if start_off > 0.0 {
                let floor = minimum.or_else(|| {
                    if paginator.balances_region() || block.layout_era() != WordLayoutEra::Word2013
                    {
                        return None;
                    }
                    let row = block.rows.get(cur)?;
                    if row.is_exact_height() || row.height_rule.as_deref() == Some("auto") {
                        return None;
                    }
                    let pitch = row.height.filter(|h| *h > 0.0 && *h <= body_capacity)?;
                    let edge = row
                        .cells
                        .iter()
                        .map(crate::measure_blocks::cell_border_height)
                        .fold(0.0_f64, f64::max);
                    Some(pitch + edge)
                });
                remaining.max(floor.unwrap_or(0.0))
            } else {
                remaining
            };
            if used + height + trailing_band(measure, cur) <= available_height {
                // The rest of this row fits whole.
                visible_body |= visible_body_row(cur, remaining);
                used += height;
                if height > remaining {
                    for cell in 0..rows[cur].cells.len() {
                        let top = active_tops
                            .and_then(|tops| tops.get(cell))
                            .copied()
                            .unwrap_or(start_off);
                        cell_clips.push(crate::types::CellClip {
                            row: cur,
                            cell,
                            top,
                            bottom: top + height,
                        });
                    }
                } else if let Some(tops) = active_tops {
                    cell_clips.extend(breaks.cell_remainder(cur, tops).clips);
                }
                cur += 1;
                row_end = cur;
                continue;
            }

            if continuation == ContinuationRule::MoveRowsWhole
                && !is_first_fragment
                && remaining <= chain_room
                // A declared minimum permits a partial row when both
                // border bands and that minimum fit at the bottom.
                && !minimum.is_some_and(|min|
                    used + min + split_band(cur, true)
                        + split_band(cur, false) <= available_height)
            {
                let state = paginator.state(state_idx);
                let true_remaining = state.content_limit - state.pen_y - used;
                if remaining + trailing_band(measure, cur) > true_remaining {
                    if row_end > start_row {
                        break;
                    }
                    if state.pen_y != state.content_top {
                        paginator.advance_for_overflow();
                        continue 'rows;
                    }
                }
            }

            // This row does not fully fit in the remaining space. Break it mid-content
            // at the deepest whole line that fits (Word's "allow row to break across
            // pages") — this keeps the row's other columns on the page where they
            // start and flows a tall vertically-merged cell across the boundary.
            // `w:cantSplit` rows (§17.4.6) only break when oversized. Exact-height
            // rows need no branch here: their break geometry holds only the full-height
            // boundary, so `snap_row_break` already returns 0 for a partial fit.
            let text_remaining = paginator.state(state_idx).content_limit
                - paginator.state(state_idx).pen_y
                - pending_spacing
                - header_overhead;
            let budget =
                available_height.min(text_remaining - resume_band) - used - split_band(cur, false);
            // At the float's original anchor, do not start another row
            // unless this first fragment can hold its declared minimum.
            // Continuations already have their own row movement policy.
            if is_first_fragment
                && cur > header_row_count
                && minimum.is_some_and(|min| min > budget && min <= body_capacity)
            {
                moved_for_minimum = true;
                break;
            }
            // Don't squeeze a first slice into less than its
            // minimum. At the top of an empty page we must still advance
            // even if the minimum itself is larger than a page.
            if floating_x.is_none()
                && !paginator.balances_region()
                && start_off == 0.0
                && active_tops.is_none()
                && let Some(row) = block.rows.get(cur)
                && row.height_rule.as_deref() != Some("auto")
                && row.height.is_some_and(|h| h > budget && h <= body_capacity)
                && (block.layout_era() == WordLayoutEra::Word2013
                    || row
                        .cells
                        .iter()
                        .any(|cell| cell.vertical_align.as_deref() == Some("center")))
            {
                if row_end > start_row && cur > header_row_count {
                    break;
                }
                let state = paginator.state(state_idx);
                if row_end == start_row && state.pen_y != state.content_top {
                    paginator.advance_for_overflow();
                    continue 'rows;
                }
            }
            let cant_split = block
                .rows
                .get(cur)
                .and_then(|r| r.cant_split)
                .unwrap_or(false);
            let row_capacity = if is_first_fragment && cur >= header_row_count {
                body_capacity
            } else {
                column_capacity - header_overhead
            };
            let unavoidable_cant_split =
                cant_split && remaining > column_capacity - header_overhead;
            let kept = if cant_split {
                0.0
            } else {
                snap_row_break(&breaks.kept, cur, start_off, budget)
            };
            // The row may have a short introductory paragraph before the
            // unplaceable inner group. Fill this column from the group too.
            let oversized_nested = !cant_split
                && remaining - kept > row_capacity
                && block.rows.get(cur).is_some_and(|row| {
                    row.cells.iter().any(|cell| {
                        cell.blocks
                            .iter()
                            .any(|b| matches!(b, crate::types::LayoutBlock::Table(_)))
                    })
                })
                && breaks.kept_oversized(cur, start_off + kept, row_capacity);
            let placeable = if unavoidable_cant_split || oversized_nested {
                snap_row_break(breaks.lines(), cur, start_off, budget).max(kept)
            } else {
                kept
            };
            let header_above_unavoidable_split = start_row == 0
                && clip_top == 0.0
                && cur == header_row_count
                && !cant_split
                && breaks.kept_oversized(cur, 0.0, row_capacity);
            let cell_slice = if active_tops.is_none() && limited_by_float {
                None
            } else {
                breaks.cell_slice(
                    cur,
                    start_off,
                    active_tops,
                    budget,
                    placeable,
                    false,
                    row_capacity,
                )
            };
            if cell_slice.as_ref().is_some_and(|slice| slice.gap_only)
                && (used > 0.0
                    || paginator.state(state_idx).pen_y != paginator.state(state_idx).content_top)
            {
                if row_end > start_row {
                    break;
                }
                paginator.advance_for_overflow();
                continue 'rows;
            }
            // A row moves whole rather than leave a cell with content no line on
            // the page, where a whole column lets every cell start.
            let cell_slice = match cell_slice {
                Some(slice)
                    if slice.starved
                        && breaks
                            .every_cell_start(cur, start_off, row_capacity)
                            .is_some() =>
                {
                    if placeable > 0.0 || (row_end > start_row && !header_above_unavoidable_split) {
                        None
                    } else if row_end == start_row
                        && paginator.state(state_idx).pen_y
                            != paginator.state(state_idx).content_top
                    {
                        paginator.advance_for_overflow();
                        continue 'rows;
                    } else {
                        Some(slice)
                    }
                }
                slice => slice,
            };
            let free_to_move = if cur == 0 {
                !kept_with_previous && !row_cant_split
            } else {
                visible_body && !block.rows.get(cur - 1).is_some_and(row_keeps_next)
            };
            if start_off == 0.0
                && free_to_move
                && !block.rows.get(cur).is_some_and(row_keeps_next)
                && cell_slice
                    .as_ref()
                    .map_or(placeable > 0.0, |slice| !slice.complete)
                && row_height <= column_capacity - header_rows_height
                && paginator.same_single_column_next_page(state_idx)
                && breaks
                    .split_minimum(cur)
                    .is_some_and(|min| min > budget + 1e-3)
            {
                keep_start_whole = true;
                if cur == start_row {
                    continue 'rows;
                }
                break;
            }
            if let Some(slice) = cell_slice {
                used += slice.height;
                row_end = cur + 1;
                if !slice.complete {
                    clip_bottom = Some(start_off + slice.height);
                    last_row_partial = true;
                    next_cell_tops = Some(slice.clips.iter().map(|clip| clip.bottom).collect());
                }
                cell_clips.extend(slice.clips);
                if slice.complete {
                    visible_body |= visible_body_row(cur, slice.height);
                    cur += 1;
                    continue;
                }
            } else if let Some(tops) = active_tops {
                if row_end > start_row {
                    break;
                }
                let minimum = breaks.cell_fresh_slice(cur, tops, row_capacity);
                if minimum <= row_capacity && minimum > budget {
                    if !paginator.has_float_bands() {
                        paginator.advance_for_overflow();
                        continue 'rows;
                    }
                    if fit_moved_cursor(paginator, minimum + header_overhead + pending_spacing) {
                        continue 'rows;
                    }
                }
                let slice = breaks
                    .cell_slice(
                        cur,
                        start_off,
                        active_tops,
                        budget,
                        placeable,
                        true,
                        row_capacity,
                    )
                    .unwrap_or_else(|| breaks.cell_remainder(cur, tops));
                used += slice.height;
                row_end = cur + 1;
                if !slice.complete {
                    clip_bottom = Some(start_off + slice.height);
                    last_row_partial = true;
                    next_cell_tops = Some(slice.clips.iter().map(|clip| clip.bottom).collect());
                }
                cell_clips.extend(slice.clips);
            } else if placeable > 0.0 {
                // Break this row mid-content at a whole-line boundary.
                used += placeable;
                row_end = cur + 1;
                clip_bottom = Some(start_off + placeable);
                last_row_partial = true;
            } else if row_end > start_row && !header_above_unavoidable_split {
                // Nothing of this row fits, but earlier rows did — end before it,
                // unless they are the header band above an unavoidable split.
            } else if !cant_split
                && !block.rows.get(cur).is_some_and(|row| row.is_exact_height())
                && snap_row_break(&breaks.kept, cur, start_off, row_capacity) > 0.0
            {
                // The paragraph rules allow a break that a whole column holds:
                // start the fragment below a float band, else in the next column.
                let slice = minimum_row_slice(block, measure, &breaks.kept, cur, start_off);
                if !paginator.has_float_bands() {
                    paginator.advance_for_overflow();
                    continue 'rows;
                }
                if fit_moved_cursor(paginator, slice + header_overhead + pending_spacing) {
                    continue 'rows;
                }
                // `ensure_fits` grants the slice at the cursor where rounding
                // left it out of the budget: place it here.
                used += slice.min(remaining);
                row_end = cur + 1;
                if slice < remaining {
                    clip_bottom = Some(start_off + slice);
                    last_row_partial = true;
                }
            } else {
                // Paragraph rules that leave no break in a column yield to whole lines.
                // If no line fits, overflow instead of looping.
                let line_break = if cant_split && !unavoidable_cant_split {
                    0.0
                } else {
                    snap_row_break(breaks.lines(), cur, start_off, budget)
                };
                if line_break > 0.0 {
                    used += line_break;
                    row_end = cur + 1;
                    clip_bottom = Some(start_off + line_break);
                    last_row_partial = true;
                } else if row_end == start_row {
                    used += remaining;
                    row_end = cur + 1;
                }
            }
            break;
        }

        let is_last_fragment = row_end == rows.len() && !last_row_partial;
        let cut_band = if clip_bottom.is_some() {
            split_band(row_end - 1, false)
        } else if !is_last_fragment && row_end > start_row {
            trailing_band(measure, row_end - 1)
        } else {
            0.0
        };
        // Count a minimum-height first slice physically without consuming
        // any part of the next logical line at the start of the next page.
        if let Some(first) = clip_bottom
            && floating_x.is_none()
            && (row_end > start_row + 1 || clip_top == 0.0)
            && let Some(row) = block.rows.get(row_end - 1)
            && row.height_rule.as_deref() != Some("auto")
            && row
                .cells
                .iter()
                .any(|cell| cell.vertical_align.as_deref() == Some("center"))
            && let Some(minimum) = row.height
            && first < minimum
            && used + cut_band + minimum - first <= available_height
        {
            used += minimum - first;
        }
        let fragment_height = header_overhead
            + resume_band
            + used
            + cut_band
            + if is_last_fragment {
                measure.bottom_band.unwrap_or(0.0)
            } else {
                0.0
            };

        let state = paginator.state(state_idx);
        let mut left = paginator.get_column_x(state.column_index);
        let mut right = left + paginator.column_width();
        let top = state.pen_y + pending_spacing;
        if !prior.is_empty() && block.layout_era() == WordLayoutEra::Word2013 {
            // Text already honors the exclusion zone at measurement. In-flow
            // tables have a fixed grid and can only use a side that fits it.
            for previous in &paginator.pages[state.page_index].fragments {
                let Fragment::Table(float) = previous else {
                    continue;
                };
                if float.is_floating != Some(true) || float.carried_from_prev.is_some() {
                    continue;
                }
                let Some((table, position)) = prior.iter().rev().find_map(|item| {
                    let LayoutBlock::Table(t) = &item.block else {
                        return None;
                    };
                    (t.id == float.block_id).then_some((t, t.floating.as_ref()?))
                }) else {
                    continue;
                };
                let bottom = float.y + float.height + position.bottom_from_text.unwrap_or(0.0);
                if bottom - pending_spacing <= state.pen_y
                    || float.y - position.top_from_text.unwrap_or(0.0) >= top + fragment_height
                {
                    continue;
                }
                let (before, after) = crate::cell_layout::collapsed_table_edges(table);
                let (gap_left, gap_right) = crate::floating_objects::table_wrap_gaps(
                    position,
                    float.width + before + after,
                    right - left,
                    float.x - before - left,
                );
                if gap_left >= right - left || gap_right >= right - left {
                    continue;
                }
                if gap_left.max(gap_right) < measure.total_width {
                    paginator.set_pen_y(state_idx, bottom - pending_spacing);
                    continue 'rows;
                }
                if gap_right > gap_left {
                    left = right - gap_right;
                } else {
                    right = left + gap_left;
                }
            }
        }
        let mut desired_x = left;
        if block.justification.as_deref() == Some("center") {
            desired_x += (right - left - measure.total_width) / 2.0;
        } else if block.justification.as_deref() == Some("right") {
            desired_x += right - left - measure.total_width
                + table_compat_x_adjust(
                    block.justification.as_deref(),
                    block.compatibility_mode,
                    block.cell_margin_left,
                );
        } else {
            let indent = block
                .indent
                .filter(|value| value.is_finite())
                .unwrap_or(0.0);
            let shift = table_compat_x_adjust(
                block.justification.as_deref(),
                block.compatibility_mode,
                block.cell_margin_left,
            );
            desired_x += indent + shift;
        }

        if let Some(x) = floating_x {
            desired_x = x;
        } else if crate::table_grid::autofit_inside_margins(block) {
            // The physical edges include the outer half of each border.
            desired_x +=
                crate::cell_layout::collapsed_grid_offset(block, block.justification.as_deref());
        }

        let fragment = Fragment::Table(TableFragment {
            block_id: block.id.clone(),
            x: desired_x,
            y: 0.0, // set by add_fragment
            width: measure.total_width,
            height: fragment_height,
            row_start: start_row,
            row_end,
            pm_start: block.pm_start,
            pm_end: block.pm_end,
            is_floating: floating_x.map(|_| true),
            carried_from_prev: Some(!is_first_fragment),
            carried_to_next: Some(!is_last_fragment),
            header_row_count: (header_overhead > 0.0).then_some(header_row_count as f64),
            clip_top: if clip_top > 0.0 { Some(clip_top) } else { None },
            clip_bottom,
            cell_clips: (!cell_clips.is_empty()).then_some(cell_clips),
        });

        paginator.add_fragment(fragment, fragment_height, 0.0, 0.0);

        let landed_idx = paginator.get_current();
        let page_index = paginator.state(landed_idx).page_index;
        if let Some(Fragment::Table(placed)) = paginator.pages[page_index].fragments.last_mut() {
            placed.x = desired_x;
        }

        // Advance the cursor. A partial last row resumes at its break point
        // (`clip_bottom`); otherwise we move past the rows just placed.
        if last_row_partial {
            row_index = row_end - 1;
            consumed = clip_bottom.unwrap_or(0.0);
            cell_tops = next_cell_tops;
        } else {
            row_index = row_end;
            consumed = 0.0;
            cell_tops = None;
        }

        // If content remains, advance to the next column/page so the next
        // iteration sees fresh space (the current page is exhausted).
        if row_index < rows.len() {
            if moved_for_minimum || cell_tops.is_some() {
                paginator.advance_for_overflow();
                continue;
            }
            let next_breaks = if block
                .rows
                .get(row_index)
                .is_some_and(|row| row.cant_split.unwrap_or(false))
            {
                breaks.lines()
            } else {
                &breaks.kept
            };
            let next_slice = if keep_start_whole {
                rows[row_index].height
            } else {
                minimum_row_slice(block, measure, next_breaks, row_index, consumed)
            };
            let next_needed = if row_index >= header_row_count
                && header_row_count > 0
                && header_rows_height + next_slice <= column_capacity
            {
                header_rows_height
            } else {
                0.0
            } + next_slice;
            paginator.ensure_fits(next_needed);
        }
    }

    for (idx, limit) in extended_limits {
        paginator.set_content_limit(idx, limit);
    }
    Ok(())
}

/// Resolves a floating table's leading-edge x on the page `state_idx`: the
/// anchor's horizontal band, an explicit `w:tblpX`, an alignment spec, or the
/// table justification, followed by Word's legacy compatibility adjustment.
fn floating_table_x(
    block: &TableBlock,
    total_width: f64,
    paginator: &Paginator,
    state_idx: usize,
) -> f64 {
    let floating = block
        .floating
        .as_ref()
        .expect("floating table hook requires tblpPr");
    let state = paginator.state(state_idx);
    let page = &paginator.pages[state.page_index];
    let column_x = paginator.get_column_x(state.column_index);
    let column_width = paginator.column_width();
    let horizontal = floating.horz_anchor.as_deref().unwrap_or("margin");
    let h_start = match horizontal {
        "page" => 0.0,
        "text" => column_x,
        _ => paginator.active_margins().left,
    };
    let h_end = match horizontal {
        "page" => page.size.w,
        "text" => column_x + column_width,
        _ => page.size.w - paginator.active_margins().right,
    };
    let inside_is_start = page.number % 2 == 1;

    let mut x = h_start;
    if let Some(offset) = floating.tblp_x.filter(|value| value.is_finite()) {
        x = h_start + offset;
    } else if let Some(spec) = floating.tblp_x_spec.as_deref() {
        let start_aligned = spec == "left"
            || (spec == "inside" && inside_is_start)
            || (spec == "outside" && !inside_is_start);
        let end_aligned = spec == "right"
            || (spec == "inside" && !inside_is_start)
            || (spec == "outside" && inside_is_start);
        if spec == "center" {
            x = h_start + (h_end - h_start - total_width) / 2.0;
        } else if end_aligned {
            x = h_end - total_width;
        } else if start_aligned {
            x = h_start;
        }
    } else if block.justification.as_deref() == Some("center") {
        x = h_start + (h_end - h_start - total_width) / 2.0;
    } else if block.justification.as_deref() == Some("right") {
        x = h_end - total_width;
    }
    let alignment = match floating.tblp_x_spec.as_deref() {
        Some("center") => Some("center"),
        Some("right") => Some("right"),
        Some("left") => Some("left"),
        Some("inside") => Some(if inside_is_start { "left" } else { "right" }),
        Some("outside") => Some(if inside_is_start { "right" } else { "left" }),
        _ => match block.justification.as_deref() {
            Some("center") => Some("center"),
            Some("right") => Some("right"),
            _ => None,
        },
    };
    if block.layout_era() == WordLayoutEra::Legacy {
        if alignment.is_none_or(|side| side == "left") {
            x += block
                .indent
                .filter(|value| value.is_finite())
                .unwrap_or(0.0);
        }
        x += table_compat_x_adjust(alignment, block.compatibility_mode, block.cell_margin_left);
    } else {
        x += crate::cell_layout::collapsed_grid_offset(block, alignment);
    }
    x
}

/// Places a `w:tblpPr` table as an overlay that normally leaves the pen alone.
pub fn layout_floating_table(
    block: &TableBlock,
    measure: &TableExtent,
    paginator: &mut Paginator,
    content_width: f64,
) -> Result<(), LayoutError> {
    if block.rows.is_empty() || measure.rows.is_empty() {
        return Err(unsupported("floating table without measurable rows"));
    }
    let initial_state = paginator.get_current();
    let column_capacity =
        paginator.state(initial_state).content_limit - paginator.state(initial_state).content_top;

    let floating = block
        .floating
        .as_ref()
        .expect("floating table hook requires tblpPr");
    let mirrored_x = matches!(floating.tblp_x_spec.as_deref(), Some("inside" | "outside"));
    let single_column_at_entry = (content_width - paginator.column_width()).abs() < f64::EPSILON;
    let tblp_y_spec = float_plan::VertSpec::parse(floating.tblp_y_spec.as_deref());
    if float_plan::falls_back_inline(
        floating.tblp_y.is_some_and(|y| y.is_finite() && y >= 0.0)
            || tblp_y_spec.is_some_and(float_plan::VertSpec::fixes_position),
        measure.total_height,
        column_capacity,
    ) {
        let floating_x = single_column_at_entry
            .then(|| floating_table_x(block, measure.total_width, paginator, initial_state));
        return layout_table_with_position(block, measure, paginator, floating_x, false);
    }
    let has_explicit_y = floating.tblp_y.is_some()
        || floating
            .tblp_y_spec
            .as_deref()
            .is_some_and(|spec| spec != "inline");
    if !has_explicit_y {
        paginator.ensure_fits(measure.total_height);
    } else if block.layout_era() == WordLayoutEra::Word2013
        && floating.vert_anchor.as_deref().unwrap_or("text") == "text"
        && floating.tblp_y.is_some_and(|n| n > 0.0)
        && paginator.state(initial_state).pen_y >= paginator.state(initial_state).content_limit
    {
        paginator.advance_for_overflow();
    }

    let state_idx = paginator.get_current();
    let state = paginator.state(state_idx);
    let page = &paginator.pages[state.page_index];
    let margins = page.body_anchor_margins.as_ref().unwrap_or(&page.margins);
    let vertical = floating.vert_anchor.as_deref().unwrap_or("text");
    let v_start = match vertical {
        "page" => 0.0,
        "text" => state.pen_y,
        _ => margins.top,
    };
    let v_end = if vertical == "page" {
        page.size.h
    } else {
        page.size.h - margins.bottom
    };
    let column_x = paginator.get_column_x(state.column_index);
    let column_width = paginator.column_width();
    let x = floating_table_x(block, measure.total_width, paginator, state_idx);

    let mut y = state.pen_y;
    if let Some(offset) = floating.tblp_y.filter(|value| value.is_finite()) {
        y = v_start + offset;
    } else if let Some(spec) = tblp_y_spec {
        y = float_plan::spec_anchor_y(
            spec,
            v_start,
            v_end,
            measure.total_height,
            state.content_limit - state.pen_y,
        );
    }
    let single_column = (content_width - column_width).abs() < f64::EPSILON;
    let mut anchor = VertAnchor::parse(floating.vert_anchor.as_deref());
    if block.layout_era() == WordLayoutEra::Legacy && vertical == "margin" && y < state.pen_y {
        // In legacy layout an explicit positive offset in the margin band
        // can wrap earlier paragraphs just like its absolute page position.
        // A zero offset or a table leaving no usable side strip follows text.
        let (left, right) = crate::floating_objects::table_wrap_gaps(
            floating,
            measure.total_width,
            column_width,
            x - column_x,
        );
        if single_column
            && floating.has_margin_offset()
            && y >= state.content_top
            && x < column_x + column_width
            && x + measure.total_width > column_x
            && left.max(right) >= crate::floating_objects::MIN_WRAP_SEGMENT_WIDTH
        {
            anchor = VertAnchor::Page;
        } else {
            y = state.pen_y;
        }
    }
    let y = if single_column {
        y
    } else {
        float_plan::whole_page_y(y, v_start, v_end, measure.total_height)
    };

    let finite = |value: Option<f64>| value.filter(|v| v.is_finite()).unwrap_or(0.0);
    let inline_tables = page
        .fragments
        .iter()
        .filter_map(|fragment| match fragment {
            Fragment::Table(previous)
                if previous.is_floating != Some(true)
                    && previous.carried_from_prev == Some(false)
                    && previous.carried_to_next == Some(false)
                    && previous.row_start == 0
                    && previous.clip_top.is_none()
                    && previous.clip_bottom.is_none() =>
            {
                Some(InlineTableBox {
                    x: previous.x,
                    y: previous.y,
                    width: previous.width,
                    height: previous.height,
                })
            }
            _ => None,
        })
        .collect();
    let inputs = FloatInputs {
        era: block.layout_era(),
        vertical: anchor,
        tblp_y: floating.tblp_y,
        tblp_y_spec,
        mirrored_x,
        single_column_at_entry,
        entry_column_capacity: column_capacity,
        single_column,
        table_width: measure.total_width,
        table_height: measure.total_height,
        x,
        y,
        column_x,
        column_width,
        left_from_text: finite(floating.left_from_text),
        right_from_text: finite(floating.right_from_text),
        bottom_from_text: finite(floating.bottom_from_text),
        pen_y: state.pen_y,
        content_top: state.content_top,
        content_limit: state.content_limit,
        page_height: page.size.h,
        footer_distance: margins.footer,
        inline_tables,
    };

    match float_plan::plan(&inputs) {
        FloatPlan::Inline => layout_table_with_position(block, measure, paginator, Some(x), false),
        FloatPlan::MoveToNextPage => {
            paginator.force_page_break();
            let next_content_width = paginator.get_content_width();
            layout_floating_table(block, measure, paginator, next_content_width)
        }
        FloatPlan::Split {
            first_limit,
            continuation,
            zero_space_before,
            full_width,
        } => {
            let pen_y = inputs.pen_y;
            let spacing = paginator.spacing(state_idx);
            if zero_space_before {
                paginator.set_spacing(state_idx, (0.0, spacing.1));
            }
            let breaks = RowBreaks::new(block, measure);
            let available = inputs.content_limit - inputs.pen_y;
            // Word positions a page-anchored split after finding the deepest
            // legal break in the body space below the anchor paragraph. The
            // first fragment must still fit on the physical sheet.
            let y = if inputs.era == WordLayoutEra::Word2013
                && inputs.vertical == VertAnchor::Page
                && inputs.tblp_y.is_some_and(f64::is_finite)
                && y + available > inputs.page_height
                && measure.total_height > inputs.entry_column_capacity
            {
                y.min(
                    inputs.page_height
                        - floating_fragment_height(block, measure, &breaks, available),
                )
            } else {
                y
            };
            paginator.set_pen_y(state_idx, y);
            layout_table_with_position_and_limit(
                block,
                measure,
                paginator,
                Some(x),
                breaks,
                first_limit,
                continuation,
                &[],
                false,
            )?;
            let last_state = paginator.get_current();
            let resume = if full_width {
                paginator.state(last_state).pen_y + inputs.bottom_from_text.max(0.0)
            } else if last_state == state_idx {
                paginator.set_spacing(state_idx, spacing);
                pen_y
            } else {
                paginator.set_spacing(last_state, (0.0, f64::INFINITY));
                let last = paginator.state(last_state);
                paginator.pages[last.page_index]
                    .fragments
                    .iter()
                    .rev()
                    .find_map(|fragment| match fragment {
                        Fragment::Table(table) if table.block_id == block.id => Some(table.y),
                        _ => None,
                    })
                    .unwrap_or(last.content_top)
            };
            paginator.set_pen_y(last_state, resume);
            Ok(())
        }
        FloatPlan::Whole { full_width } => {
            // A whole float bypasses add_fragment, so restore its anchor's
            // deferred paragraph spacing here. A wrapping paragraph still
            // needs that spacing, a cleared one must not pay it twice.
            let y = if anchor == VertAnchor::Text {
                let (deferred, spent) = paginator.spacing(state_idx);
                if full_width.is_some() {
                    paginator.set_spacing(state_idx, (0.0, spent));
                }
                if single_column {
                    y + deferred
                } else {
                    float_plan::whole_page_y(y + deferred, v_start, v_end, measure.total_height)
                }
            } else {
                y
            };
            let fragment = Fragment::Table(TableFragment {
                block_id: block.id.clone(),
                x,
                y,
                width: measure.total_width,
                height: measure.total_height,
                row_start: 0,
                row_end: block.rows.len(),
                pm_start: block.pm_start,
                pm_end: block.pm_end,
                is_floating: Some(true),
                carried_from_prev: None,
                carried_to_next: None,
                header_row_count: None,
                clip_top: None,
                clip_bottom: None,
                cell_clips: None,
            });
            paginator.push_fragment_direct(fragment);

            if let Some(band) = full_width {
                let band_bottom = y + measure.total_height + inputs.bottom_from_text;
                if band == FullWidthBand::ClearOrPush
                    && paginator
                        .clear_float_band(state_idx, y, band_bottom)
                        .is_some()
                {
                    return Ok(());
                }
                let pen_y = paginator.state(state_idx).pen_y;
                let advance_to = pen_y.max(y) + measure.total_height + inputs.bottom_from_text;
                if advance_to > pen_y {
                    paginator.set_pen_y(state_idx, advance_to);
                }
            }
            Ok(())
        }
    }
}
