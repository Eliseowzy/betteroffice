//! Greedy line filling over the per-cluster advance tables built by
//! [`super::prepare`].
//!
//! This module owns every wrap decision and all vertical arithmetic: where a
//! line breaks, how tall its box is, how floats narrow or displace it, and
//! which [`TypesetRowOut`] fields come out. The rules it enforces:
//!
//! - Trailing spaces retain their advance but do not force a word to wrap.
//!   [`WRAP_SLACK_PX`] absorbs floating-point rounding at the line edge.
//! - A word too wide for a whole line starts afresh after a word space.
//!   Each line then takes the longest cluster prefix that
//!   fits, with a forced minimum of one cluster so filling always terminates.
//!   Cuts land on cluster boundaries, so no ligature, combining sequence or
//!   surrogate pair is ever split.
//! - Line metrics follow the largest font on the line: the first
//!   font-bearing contribution claims it, and only a strictly larger size
//!   displaces it. Ascent, descent and leading are per-contribution maxima,
//!   so even a text run with no characters raises the line box. A line with
//!   no font-bearing run at all takes the paragraph mark's face, as Word
//!   does, and only without one falls back to a 0.8/0.2 em ascent/descent
//!   split on a [`DEFAULT_SINGLE_LINE_RATIO`] basis.
//! - The emitted `ascent`/`descent` are the *spacing-ruled* pair, not the raw
//!   content metrics, so `ascent + descent <= lineHeight` always holds: an
//!   `exact`, floored `atLeast` or sub-single box moves the pair rather than
//!   overflowing the box. An image-grown line overrides both and the
//!   identity still holds.
//! - A tall inline image sits on the baseline with text descent below it;
//!   alone on its line it takes the image's own height plus only the room a
//!   multiple (`auto`) rule adds to the paragraph mark's line.
//!   Block images retain a descent buffer above and below their footprint.
//! - Float geometry is probed per line at the running Y with a fixed
//!   default-font-size estimate, then re-tested against `fullWidthBlock` bands
//!   once the line closes and its box is known. That running Y advances by each
//!   line's *text* height, so image growth never shifts the next probe; float
//!   skips do, since they move the line itself. The first line's box reaches up
//!   to the paragraph top, so `spacing.before` is tested with it and spent
//!   again below whatever the line clears.
//! - `totalHeight` is Σ (line height + `floatSkipBefore`) plus
//!   `spacing.before` and `spacing.after`.

use crate::font_store::FontId;

use super::floats;
use super::input::{CompatIn, FloatSegmentIn, FloatZoneIn, RunIn, SpacingIn, TabStopIn};
use super::prepare::{
    CharAdv, PreparedField, PreparedImage, PreparedRun, PreparedTab, PreparedText, ShapedSegment,
    TextContent,
};
use super::{
    GlyphRunHead, GlyphRunWriter, MAX_LINES, MeasureError, ParagraphContext, ParagraphExtentOut,
    TypesetBidiSliceOut, TypesetClusterAdvanceOut, TypesetRowOut, TypesetRowSegmentOut,
    TypesetRunAdvanceOut, pt_to_px,
};
use crate::word_metrics as wm;

use super::tabs;

/// Floating-point tolerance at the line edge.
const WRAP_SLACK_PX: f32 = 1e-3;
/// Empty-paragraph line height floor, as a multiple of the font size; applies
/// under the `auto` and `atLeast` rules only.
const WORD_SINGLE_LINE_FLOOR: f32 = 1.15;
/// Single-line basis for a line carrying no font-bearing run.
const DEFAULT_SINGLE_LINE_RATIO: f32 = 1.15;

/// Everything the filler needs that is fixed for the whole paragraph.
pub(super) struct FillParams<'a> {
    pub justify: bool,
    pub space_shrink_limit: f32,
    pub store: &'a crate::font_store::FontStore,
    pub prepared: &'a [PreparedRun],
    pub context: &'a ParagraphContext<'a>,
    pub spacing: Option<&'a SpacingIn>,
    /// Content width for every line after the first (indents applied).
    pub body_width: f32,
    /// Content width for the first line (first-line/hanging offset applied).
    pub first_line_width: f32,
    /// Default font size used to seed line metrics.
    pub default_font_size_pt: f32,
    /// The paragraph mark's own face and size, used for a line that ends up
    /// carrying no font-bearing run. `None` falls back to a synthetic box.
    pub mark_font: Option<(FontId, f32)>,
    /// Style-level font of the paragraph's runs; sizes an image-only line.
    pub run_font: Option<(FontId, f32)>,
    pub(super) marker_ascent: Option<f32>,
    pub compat: &'a CompatIn,
    /// Custom tab stops (`attrs.tabs`), positions in twips.
    pub tabs: &'a [TabStopIn],
    /// Default tab stop interval (`w:defaultTabStop`) in twips.
    pub default_tab_twips: f32,
    /// `indent.left` in px — tab stops are content-area-relative, so the
    /// indent is added back when converting line x to grid coordinates.
    pub indent_left_px: f32,
    /// `firstLine − hanging` in px, applied to grid x on the first line only.
    pub first_line_offset_px: f32,
    /// Validated float exclusion zones.
    pub zones: &'a [FloatZoneIn],
    /// Paragraph Y in the floating-zone coordinate space.
    pub paragraph_y_offset: f32,
    pub authoritative_shaping: bool,
}

/// The line currently being filled. Reset wholesale by `start_new_line`.
struct LineState {
    head_run: u32,
    head_char: u32,
    tail_run: u32,
    tail_char: u32,
    width: f32,
    space_width: f32,
    ea_space_width: f32,
    ea_space_em: f32,
    /// The room R measured where a word continuing into the next run began.
    word_room: Option<f32>,
    max_font_size_pt: f32,
    max_font: Option<FontId>,
    font_extents: FontExtents,
    max_plain_space_start_size_pt: f32,
    max_visible_size_pt: f32,
    /// Inline drawing extents on either side of the shared text baseline.
    max_image_height_px: f32,
    image_depth_px: f32,
    multiple_lowered_drawings: bool,
    math_ascent_px: f32,
    math_depth_px: f32,
    available: f32,
    /// Float margin from the content left edge.
    left_offset: f32,
    /// Float margin from the content right edge.
    right_offset: f32,
    /// Split strips from centered floating exclusions.
    segment_zones: Option<Vec<FloatSegmentIn>>,
    contributions: Vec<LineContribution>,
    shrink_budget: f32,
    shrink_marks: u32,
}

/// The last mark can use the white space at the line edge independently.
fn line_shrink(sum: f32, marks: u32, end: f32, paragraph_end: bool, dense_cell: bool) -> f32 {
    if end > 0.0 && paragraph_end {
        // Allow up to one more em inside the last line, in addition to the half-em edge.
        sum.min(3.0 * end)
    } else if end > 0.0 {
        end + usable_shrink(sum - end, marks - 1)
    } else if dense_cell && marks > 0 {
        // With no word spacing to absorb an overrun, a dense cell
        // allows one average mark of interior compression.
        sum / marks as f32
    } else {
        usable_shrink(sum, marks)
    }
}

fn usable_shrink(sum: f32, marks: u32) -> f32 {
    if marks == 0 {
        0.0
    } else {
        sum * 2.0 / (marks as f32 + 1.0)
    }
}

#[derive(Default)]
struct FontExtents {
    ascent: f32,
    descent: f32,
    below_baseline: f32,
}

impl FontExtents {
    fn include(&mut self, line: wm::LineBox, shift: f32) {
        self.ascent = self.ascent.max((line.ascent + shift).max(0.0));
        self.descent = self.descent.max((line.descent - shift).max(0.0));
        self.below_baseline = self
            .below_baseline
            .max((line.descent + line.leading - shift).max(0.0));
    }

    fn line_box(&self) -> wm::LineBox {
        wm::LineBox {
            ascent: self.ascent,
            descent: self.descent,
            leading: self.below_baseline - self.descent,
        }
    }
}

/// One advance-bearing piece of the current line, recorded in logical order.
/// `logical_order` is `run_index × 1_000_000 + position within the run`, so a
/// single key orders the whole paragraph. `shaped_cluster` distinguishes text
/// clusters (which reach `clusterAdvances`) from atomic runs such as tabs,
/// fields and images (which do not).
#[derive(Debug, Clone, Copy)]
struct LineContribution {
    run_index: u32,
    start_char: u32,
    end_char: u32,
    advance: f32,
    level: u8,
    logical_order: u32,
    shaped_cluster: bool,
    compressible_space: bool,
    is_fit_space: bool,
    ea_space: bool,
    may_overflow: bool,
    shrink: f32,
}

/// Fill state: the paragraph's finished lines, the line in progress, and the
/// vertical position driving float probes.
struct Filler<'a> {
    p: &'a FillParams<'a>,
    rule: wm::LineSpacingRule,
    compat: wm::CompatFlags,
    lines: Vec<TypesetRowOut>,
    cur: LineState,
    /// Running text-height Y within the paragraph.
    cumulative_height: f32,
    /// Float skip attached to the next finalized line.
    pending_float_skip: f32,
    /// Per prepared run, the width of the text after it that continues the
    /// word it ends in; see [`word_continuations`].
    continuations: Vec<f32>,
}

/// Paragraph space-before in px, floored at zero.
fn space_before(p: &FillParams) -> f32 {
    p.spacing
        .and_then(|spacing| spacing.before)
        .unwrap_or(0.0)
        .max(0.0)
}

/// Absolute top of the box a line is tested against. `cumulative` counts from
/// the paragraph's text top, so space-before is added back; `lead` is the part
/// of that space the box reclaims, which is all of it for the first line.
fn float_probe_top(p: &FillParams, cumulative: f32, lead: f32) -> f32 {
    p.paragraph_y_offset + cumulative + space_before(p) - lead
}

/// Hops the running Y past any float leaving less than
/// [`floats::MIN_WRAP_SEGMENT_WIDTH`] of usable room. `lead` extends the probe
/// box up to the paragraph top for the first line: Word tests space-before
/// together with that line and spends it again below whatever the line clears.
/// The skipped pixels are added to both the running Y and the pending
/// `floatSkipBefore`. Returns the line's resolved top, which callers resolve
/// margins at — derived from the hop, not re-added, so a line landing on a
/// zone edge does not round back inside it.
fn skip_obstructing_floats(
    p: &FillParams,
    line_height: f32,
    lead: f32,
    line_max_width: f32,
    cumulative: &mut f32,
    pending: &mut f32,
) -> f32 {
    if p.zones.is_empty() {
        return float_probe_top(p, *cumulative, 0.0);
    }
    let absolute_y = float_probe_top(p, *cumulative, lead);
    let clear = floats::find_clear_line_y(
        absolute_y,
        line_height + lead,
        p.zones,
        line_max_width,
        floats::MIN_WRAP_SEGMENT_WIDTH,
    );
    if clear <= absolute_y {
        return float_probe_top(p, *cumulative, 0.0);
    }
    *cumulative += clear - absolute_y;
    *pending += clear - absolute_y;
    clear + lead
}

/// Probe height for zone intersection tests: the default font size in px,
/// never the line's own metrics, which are unknown until the line closes.
fn estimated_line_height(p: &FillParams) -> f32 {
    pt_to_px(p.default_font_size_pt)
}

/// The single-line box of the paragraph's largest text under its spacing rule,
/// never shorter than [`estimated_line_height`].
fn line_box_estimate(p: &FillParams) -> f32 {
    let floor = estimated_line_height(p);
    let largest = p
        .prepared
        .iter()
        .filter_map(|run| match run {
            PreparedRun::Text(text) if !text.chars.is_empty() => {
                Some((text.font_size_pt, text.metrics_font))
            }
            _ => None,
        })
        .fold(None::<(f32, FontId)>, |best, run| match best {
            Some(best) if best.0 >= run.0 => Some(best),
            _ => Some(run),
        });
    let Some((size_pt, font)) = largest else {
        return floor;
    };
    let Ok(metrics) = p.store.metrics(font) else {
        return floor;
    };
    let content = wm::single_line_box(metrics, pt_to_px(size_pt), &to_flags(p.compat));
    wm::apply_spacing_rule(content, &rule_from_spacing(p.spacing))
        .height()
        .max(floor)
}

/// Margins for a line opening at `line_top`. Word tests a float against the
/// line's box, so a line whose box reaches a float's top edge wraps beside it;
/// the box is not known until the line closes, so the paragraph's single-line
/// box stands in for it. Where that box would leave less than a usable strip,
/// the default-size probe decides, as the hop past obstructions does.
fn opening_margins(p: &FillParams, line_top: f32, width: f32) -> floats::LineMargins {
    let at = |height: f32| {
        floats::floating_margins(
            line_top - p.paragraph_y_offset,
            height,
            p.zones,
            p.paragraph_y_offset,
            width,
        )
    };
    let boxed = at(line_box_estimate(p));
    if floats::available_width(&boxed, width) >= floats::MIN_WRAP_SEGMENT_WIDTH {
        boxed
    } else {
        at(estimated_line_height(p))
    }
}

/// Wraps the prepared runs into lines and totals the paragraph height.
///
/// The first line's float context is resolved before any content is placed:
/// probe at the paragraph top, hop past obstructions, then take the margins
/// at the Y actually reached.
pub(super) fn fill(p: FillParams) -> Result<ParagraphExtentOut, MeasureError> {
    let rule = rule_from_spacing(p.spacing);
    let compat = to_flags(p.compat);

    // Probe initial float margins with the default-font height.
    let mut cumulative_height = 0.0f32;
    let mut pending_float_skip = 0.0f32;
    let estimated = estimated_line_height(&p);
    let first_top = skip_obstructing_floats(
        &p,
        estimated,
        space_before(&p),
        p.first_line_width,
        &mut cumulative_height,
        &mut pending_float_skip,
    );
    let first_margins = opening_margins(&p, first_top, p.first_line_width);
    let first_available = floats::available_width(&first_margins, p.first_line_width).max(1.0);

    let mut filler = Filler {
        cur: LineState {
            head_run: 0,
            head_char: 0,
            tail_run: 0,
            tail_char: 0,
            width: 0.0,
            space_width: 0.0,
            ea_space_width: 0.0,
            ea_space_em: 0.0,
            word_room: None,
            max_font_size_pt: p.default_font_size_pt,
            max_font: None,
            font_extents: FontExtents::default(),
            max_plain_space_start_size_pt: 0.0,
            max_visible_size_pt: 0.0,
            max_image_height_px: 0.0,
            image_depth_px: 0.0,
            multiple_lowered_drawings: false,
            math_ascent_px: 0.0,
            math_depth_px: 0.0,
            available: first_available,
            left_offset: first_margins.text_left(),
            right_offset: first_margins.right,
            segment_zones: first_margins.segments,
            contributions: Vec::new(),
            shrink_budget: 0.0,
            shrink_marks: 0,
        },
        p: &p,
        rule,
        compat,
        lines: Vec::new(),
        cumulative_height,
        pending_float_skip,
        continuations: word_continuations(p.prepared, p.context.runs),
    };
    filler.run()?;

    // Total height includes line skips and paragraph spacing.
    let mut total: f32 = filler
        .lines
        .iter()
        .map(|l| l.line_height + l.float_skip_before.unwrap_or(0.0))
        .sum();
    if let Some(sp) = p.spacing {
        total += sp.before.unwrap_or(0.0) + sp.after.unwrap_or(0.0);
    }
    Ok(ParagraphExtentOut {
        kind: "paragraph",
        lines: filler.lines,
        total_height: total,
    })
}

fn spaced_line_box(
    content: wm::LineBox,
    rule: wm::LineSpacingRule,
    context: &ParagraphContext,
    line: Option<&LineState>,
    word_grid: bool,
    flags: &wm::CompatFlags,
) -> (wm::LineBox, wm::LineBox, Option<f32>) {
    let snap_pitch_px = context.snap_pitch_px.filter(|_| match rule {
        wm::LineSpacingRule::Auto { .. } => {
            context.all_runs_snap
                || line.is_none_or(|line| {
                    line.contributions.iter().all(|part| {
                        context
                            .runs
                            .get(part.run_index as usize)
                            .is_none_or(|run| run.snap_to_grid != Some(false))
                    })
                })
        }
        wm::LineSpacingRule::AtLeast { .. } => word_grid,
        wm::LineSpacingRule::Exact { .. } => false,
    });
    let snapped = match snap_pitch_px {
        Some(pitch) if exact_metrics(flags) => wm::snap_exact_line_box(content, pitch),
        Some(pitch) => wm::snap_line_box(content, pitch),
        None => content,
    };
    if word_grid
        && let (Some(pitch), wm::LineSpacingRule::Auto { line_240ths }) = (snap_pitch_px, rule)
        && line_240ths > 240
        && f64::from(line_240ths) <= f64::from((snapped.height() / pitch).round()) * 240.0
    {
        return (snapped, snapped, snap_pitch_px);
    }
    let ruled = wm::apply_spacing_rule(snapped, &rule);
    (snapped, ruled, snap_pitch_px)
}

fn marker_ascent_raise(
    marker_ascent: Option<f32>,
    content: wm::LineBox,
    rule: wm::LineSpacingRule,
    line_height: f32,
) -> f32 {
    let Some(ascent) = marker_ascent.filter(|&ascent| ascent > content.ascent) else {
        return 0.0;
    };
    match rule {
        wm::LineSpacingRule::Auto { .. } => ascent - content.ascent,
        wm::LineSpacingRule::AtLeast { .. } => {
            (wm::LineBox { ascent, ..content }.height() - line_height).max(0.0)
        }
        wm::LineSpacingRule::Exact { .. } => 0.0,
    }
}

/// Measures an empty or whitespace-only paragraph as one zero-width line at
/// the ruled height of `font` at `size_pt`, floored at
/// [`WORD_SINGLE_LINE_FLOOR`] × the font size under every rule but `exact`.
/// `unfloored_single` lifts that floor for single spacing.
///
/// `floats` carries the zone list and the paragraph's absolute Y. The line has
/// no width to narrow, so only a `fullWidthBlock` band moves it, and it drops
/// below any band its box reaches.
pub(super) fn empty_paragraph_extent(
    store: &crate::font_store::FontStore,
    (font, size_pt, unfloored_single, has_grid): (FontId, f32, bool, bool),
    spacing: Option<&SpacingIn>,
    compat: &CompatIn,
    context: &ParagraphContext,
    floats: (&[FloatZoneIn], f32),
    marker_ascent: Option<f32>,
) -> Result<ParagraphExtentOut, MeasureError> {
    let flags = to_flags(compat);
    let metrics = store
        .line_metrics(font, &flags)
        .map_err(|e| MeasureError::Invalid(e.to_string()))?;
    let size_px = pt_to_px(size_pt);
    let content = wm::single_line_box(metrics, size_px, &flags);
    let rule = rule_from_spacing(spacing);
    let floor = size_px * WORD_SINGLE_LINE_FLOOR;
    let floored = if context
        .snap_pitch_px
        .is_some_and(|pitch| floor > pitch * (1.0 + 4.0 * f32::EPSILON))
        && matches!(rule, wm::LineSpacingRule::Auto { line_240ths: 240 })
        && !unfloored_single
    {
        wm::LineBox {
            leading: content.leading + (floor - content.height()).max(0.0),
            ..content
        }
    } else {
        content
    };
    let (_, mut ruled, snap_pitch_px) =
        spaced_line_box(floored, rule, context, None, false, &flags);
    if let Some(pitch) = snap_pitch_px
        && matches!(
            rule,
            wm::LineSpacingRule::Auto {
                line_240ths: 1..240
            }
        )
    {
        ruled = if exact_metrics(&flags) {
            wm::snap_exact_line_box(floored, pitch)
        } else {
            wm::snap_line_box(floored, pitch)
        };
    }
    let ruled_height = ruled.height();
    let unfloored =
        unfloored_single && !has_grid && rule == wm::LineSpacingRule::Auto { line_240ths: 240 };
    let mut line_height = if floor_applies(&rule) && !unfloored {
        ruled_height.max(size_px * WORD_SINGLE_LINE_FLOOR)
    } else {
        ruled_height
    };
    if snap_pitch_px.is_none() {
        let raise = marker_ascent_raise(marker_ascent, content, rule, ruled_height);
        ruled.ascent += raise;
        line_height = line_height.max(ruled_height + raise);
    }

    let (zones, paragraph_y_offset) = floats;
    // Space-before is part of the box Word tests, and is spent again below.
    let before = spacing
        .and_then(|value| value.before)
        .unwrap_or(0.0)
        .max(0.0);
    // Extra leading below an empty mark is available to a wrapped object.
    let collision_height = if compat.compatibility_mode.is_some_and(|mode| mode >= 15.0)
        && snap_pitch_px.is_none()
        && floor_applies(&rule)
    {
        line_height.min(content.height())
    } else {
        line_height
    };
    let skip =
        floats::clear_full_width_band_y(paragraph_y_offset, before + collision_height, zones)
            - paragraph_y_offset;
    let float_skip_before = (skip > 0.0).then_some(skip);

    let mut total = line_height + float_skip_before.unwrap_or(0.0);
    if let Some(sp) = spacing {
        total += sp.before.unwrap_or(0.0) + sp.after.unwrap_or(0.0);
    }
    Ok(ParagraphExtentOut {
        kind: "paragraph",
        lines: vec![TypesetRowOut {
            head_run: 0,
            head_char: 0,
            tail_run: 0,
            tail_char: 0,
            width: 0.0,
            ascent: ruled.ascent,
            descent: ruled.descent,
            line_height,
            left_offset: None,
            right_offset: None,
            segments: None,
            float_skip_before,
            marker_tab_offset: None,
            inline_list_marker: None,
            run_advances: None,
            cluster_advances: None,
            bidi_slices: None,
            glyph_runs: None,
        }],
        total_height: total,
    })
}

impl Filler<'_> {
    /// Places every prepared run in order, then closes the last line. A
    /// paragraph therefore always emits at least one line.
    fn run(&mut self) -> Result<(), MeasureError> {
        for (run_index, prun) in self.p.prepared.iter().enumerate() {
            let ri = run_index as u32;
            match prun {
                PreparedRun::LineBreak => {
                    if self.cur.head_run == ri
                        && let Some(size) = self
                            .p
                            .context
                            .runs
                            .get(run_index)
                            .and_then(|run| run.font_size)
                    {
                        super::input::validate_pt_size(size, "run.fontSize")?;
                        if let Some((font, _)) = self.p.mark_font {
                            self.update_max_font(size, font, 0.0);
                        } else {
                            self.cur.max_font_size_pt = size;
                        }
                    }
                    // A soft return closes before its run and reopens after it.
                    self.cur.tail_run = ri;
                    self.cur.tail_char = 0;
                    self.start_new_line(ri + 1, 0)?;
                }
                PreparedRun::Text(t) => self.fill_text_run(ri, t)?,
                PreparedRun::Tab(t) => self.fill_tab_run(run_index, *t)?,
                PreparedRun::Field(f) => self.fill_field_run(ri, *f)?,
                PreparedRun::InlineImage(img) => self.fill_inline_image(ri, *img)?,
                PreparedRun::OwnLineImage(img) => self.fill_own_line_image(ri, *img)?,
                PreparedRun::SkippedImage { bidi_level, .. } => {
                    // Floating images advance the logical span without width.
                    self.cur.tail_run = ri;
                    self.cur.tail_char = 1;
                    self.record_atomic(ri, 0, 1, 0.0, *bidi_level);
                }
                PreparedRun::Hidden { utf16_len } => {
                    self.cur.tail_run = ri;
                    self.cur.tail_char = *utf16_len;
                }
            }
        }
        self.finalize_line()
    }

    /// Place an inline image at its declared extent.
    fn fill_inline_image(&mut self, ri: u32, img: PreparedImage) -> Result<(), MeasureError> {
        if self.cur.width > 0.0 && self.cur.width + img.width > self.cur.available + WRAP_SLACK_PX {
            self.start_new_line(ri, 0)?;
        }
        if let Some(depth) = img.depth {
            self.cur.math_ascent_px = self.cur.math_ascent_px.max(img.height - depth);
            self.cur.math_depth_px = self.cur.math_depth_px.max(depth);
        } else {
            let run = self.p.context.runs.get(ri as usize);
            if !matches!(self.rule, wm::LineSpacingRule::Exact { .. })
                || run.is_some_and(|r| r.position.is_some())
            {
                let drop = run
                    .and_then(|r| r.position_px)
                    .filter(|v| v.is_finite() && *v < 0.0 && -*v <= img.height)
                    .map_or(0.0, |v| -v);
                self.cur.max_image_height_px = self.cur.max_image_height_px.max(img.height - drop);
                self.cur.multiple_lowered_drawings |= drop > 0.0 && self.cur.image_depth_px > 0.0;
                self.cur.image_depth_px = self.cur.image_depth_px.max(drop);
            }
        }
        self.record_atomic(ri, 0, 1, img.width, img.bidi_level);
        self.cur.width += img.width;
        self.cur.tail_run = ri;
        self.cur.tail_char = 1;
        Ok(())
    }

    /// Gives a block or `topAndBottom` image its own line: finish any line
    /// already carrying content, take the image's *declared* height plus wrap
    /// distances as the whole box (no column fit), add no width, and open a
    /// fresh line. When the image is the paragraph's last run that fresh line
    /// closes empty.
    fn fill_own_line_image(&mut self, ri: u32, img: PreparedImage) -> Result<(), MeasureError> {
        if self.cur.width > 0.0 {
            self.start_new_line(ri, 0)?;
        }
        self.cur.tail_run = ri;
        self.cur.tail_char = 1;
        self.cur.max_image_height_px = img.height + img.dist_top + img.dist_bottom;
        self.record_atomic(ri, 0, 1, 0.0, img.bidi_level);
        self.start_new_line(ri + 1, 0)?;
        Ok(())
    }

    /// Places a premeasured field as one unbreakable unit: it wraps whole to
    /// the next line rather than splitting, but never off an empty line.
    fn fill_field_run(&mut self, ri: u32, f: PreparedField) -> Result<(), MeasureError> {
        if self.cur.width > 0.0 && self.cur.width + f.width > self.cur.available + WRAP_SLACK_PX {
            self.start_new_line(ri, 0)?;
        }
        self.update_max_font(f.font_size_pt, f.metrics_font, f.baseline_shift_px);
        self.record_atomic(ri, 0, 1, f.width, f.bidi_level);
        self.cur.width += f.width;
        self.cur.tail_run = ri;
        self.cur.tail_char = 1;
        Ok(())
    }

    /// Places a tab against the stop grid, recomputing its width after wrapping.
    ///
    /// A `start` stop that leaves the word after it no room takes the tab to
    /// the next line with it — Word never strands that word at the paragraph
    /// indent while its tab sits on the line above. Content too wide for a
    /// whole line cannot be stranded, so the tab keeps its line for that.
    fn fill_tab_run(&mut self, run_index: usize, t: PreparedTab) -> Result<(), MeasureError> {
        let ri = run_index as u32;
        let following = &self.p.prepared[run_index + 1..];
        let mut tab = self.tab_width(following);
        let word = if tab.reserves_following {
            0.0
        } else {
            self.first_word_after(run_index)
        };
        let overflows = self.cur.width + tab.width > self.cur.available + WRAP_SLACK_PX;
        let strands_word = self.cur.width > 0.0
            && word > 0.0
            && word <= self.cur.available + WRAP_SLACK_PX
            && self.cur.width + tab.width + word > self.cur.available + WRAP_SLACK_PX;
        if overflows || strands_word {
            self.start_new_line(ri, 0)?;
            tab = self.tab_width(following);
        }

        self.update_max_font(t.font_size_pt, t.metrics_font, 0.0);
        if self.cur.max_visible_size_pt > 0.0 {
            self.cur.max_plain_space_start_size_pt =
                self.cur.max_plain_space_start_size_pt.max(t.font_size_pt);
        }
        self.record_atomic(ri, 0, 1, tab.width, t.bidi_level);
        self.cur.width += tab.width;
        self.cur.tail_run = ri;
        self.cur.tail_char = 1;
        Ok(())
    }

    /// Width of what the tab has to fit beside it on this line: the span up to
    /// the first break opportunity, which can run past the end of one text run.
    /// Unlike the declared width for an `end` stop to anchor on, this counts
    /// only content that shares the line. An own-line image never does, and
    /// a floating image carries no line width.
    fn first_word_after(&self, tab_index: usize) -> f32 {
        for (index, prun) in self.p.prepared.iter().enumerate().skip(tab_index + 1) {
            match prun {
                PreparedRun::Tab(_) | PreparedRun::LineBreak | PreparedRun::OwnLineImage(_) => {
                    break;
                }
                PreparedRun::Text(t) => {
                    if t.chars.is_empty() {
                        continue;
                    }
                    let end = t.breaks.first().copied().unwrap_or(t.chars.len());
                    let lead = wrapping_width(&t.chars[..end], t.letter_spacing);
                    // At a run boundary, use the same break decision as the
                    // text filler. A formatting change need not join two words.
                    return if end == t.chars.len() {
                        lead + self.continuations[index]
                    } else {
                        lead
                    };
                }
                PreparedRun::Field(f) => return f.width,
                PreparedRun::InlineImage(img) => return img.width,
                PreparedRun::SkippedImage { .. } | PreparedRun::Hidden { .. } => {}
            }
        }
        0.0
    }

    fn tab_width(&mut self, following: &[PreparedRun]) -> tabs::TabAdvance {
        let line_x = self.cur.width + self.cur.left_offset;
        let is_first_line = self.lines.is_empty();
        let content_x = self.p.indent_left_px
            + if is_first_line {
                self.p.first_line_offset_px
            } else {
                0.0
            }
            + line_x;
        let full_width = if is_first_line {
            self.p.first_line_width
        } else {
            self.p.body_width
        };
        let line_edge_is_paragraph_edge = self.cur.left_offset == 0.0
            && self.cur.right_offset == 0.0
            && self.cur.available == full_width
            && self.cur.segment_zones.as_deref().is_none_or(
                |segments| matches!(segments, [segment] if segment.available_width == full_width),
            );
        // Word 2010 and earlier allow a final right tab past the margin.
        // Never extend a cell, a float exclusion or another line's width.
        if line_edge_is_paragraph_edge
            && !self.p.context.in_table_cell
            && self
                .p
                .compat
                .compatibility_mode
                .is_some_and(|mode| (1.0..=14.0).contains(&mode))
            && let Some(edge) = tabs::terminal_right_edge(
                content_x,
                self.p.tabs,
                tabs::px_to_twips(self.p.indent_left_px),
                following,
                self.p.default_tab_twips,
            )
        {
            self.cur.available = self.cur.available.max(self.cur.width + edge - content_x);
        }
        tabs::calculate_line_tab_width(
            content_x,
            self.p.tabs,
            tabs::px_to_twips(self.p.indent_left_px),
            following,
            self.cur.available - self.cur.width,
            line_edge_is_paragraph_edge,
            self.p.default_tab_twips,
        )
    }

    /// Fills a text run word by word, a word being the span up to the next
    /// UAX-14 break opportunity and so including its trailing space. Words
    /// wider than a whole line are chopped at cluster boundaries with a
    /// forced minimum of one cluster per line.
    fn fill_text_run(&mut self, ri: u32, t: &PreparedText) -> Result<(), MeasureError> {
        if t.chars.is_empty() {
            self.update_max_font(t.font_size_pt, t.metrics_font, t.baseline_shift_px);
            self.cur.tail_run = ri;
            self.cur.tail_char = 0;
            return Ok(());
        }

        let mut char_idx = 0usize;
        let mut break_cursor = 0usize;
        while char_idx < t.chars.len() {
            while break_cursor < t.breaks.len() && t.breaks[break_cursor] <= char_idx {
                break_cursor += 1;
            }
            let next_break = t.breaks.get(break_cursor).copied().unwrap_or(t.chars.len());

            // The word includes its trailing space; its full width lands on
            // the line it ends (TypesetRow.width keeps trailing spaces).
            let word = &t.chars[char_idx..next_break];
            let word_width = span_width(word, t.letter_spacing);
            let fitting_width = wrapping_width(word, t.letter_spacing);
            let joined_width = if next_break == t.chars.len() {
                let next = self.continuations[ri as usize];
                if next > 0.0
                    && self
                        .p
                        .context
                        .runs
                        .get(ri as usize)
                        .is_some_and(|run| run.display_code)
                {
                    word_width + next
                } else {
                    fitting_width + next
                }
            } else {
                fitting_width
            };
            // A nonbreaking continuation may exceed a full line. Move its
            // leading word at the last legal break before resorting to a
            // cluster split inside the continuation on the next line.
            let wrap_width = if joined_width <= self.p.body_width + WRAP_SLACK_PX
                || (char_idx > 0
                    && joined_width > fitting_width
                    && matches!(self.p.prepared.get(ri as usize + 1),
                        Some(PreparedRun::Text(next)) if next.chars.first().is_some_and(|c| c.content.has_nbsp)))
            {
                joined_width
            } else {
                fitting_width
            };
            let carried_room = self.cur.word_room.take();
            let word_shrink: f32 = word.iter().map(|c| c.shrink).sum();
            let word_marks = word.iter().filter(|c| c.shrink > 0.0).count() as u32;
            let last = word.iter().rev().find(|c| !c.is_fit_space);
            let end = last.map_or(0.0, |c| c.shrink);
            let budget = self.cur.shrink_budget + word_shrink;
            let at_end = next_break == t.chars.len() && ri as usize + 1 == self.p.prepared.len();
            let shrink_room = line_shrink(
                budget,
                self.cur.shrink_marks + word_marks,
                end,
                at_end,
                self.p.context.in_table_cell
                    && self.cur.space_width == 0.0
                    && self.cur.ea_space_width == 0.0,
            );

            // Exhaust interior bearings before hanging the ink at the edge.
            // The last unbreakable group can recover up to half its own
            // width beyond its marks, including the remaining half-mark.
            let shrink_room = if end > 0.0
                && budget > end
                && joined_width == fitting_width
                && last.is_some_and(|c| c.may_overflow)
            {
                shrink_room.max((budget + end).min(word_shrink + fitting_width * 0.5))
            } else {
                shrink_room
            };
            // An indivisible word can exceed the line while each style run
            // fits alone. Do not treat the seam before NBSP as a legal break.
            let splits_glued_word = char_idx == 0
                && word[0].content.has_nbsp
                && ri > 0
                && self.continuations[ri as usize - 1] > 0.0
                && self.cur.width + fitting_width - word_shrink
                    > self.cur.available + WRAP_SLACK_PX;
            if splits_glued_word || fitting_width - word_shrink > self.cur.available + WRAP_SLACK_PX
            {
                // Use the preceding word space before splitting the word.
                // A formatting boundary or indentation alone is not a word space.
                if self
                    .cur
                    .contributions
                    .last()
                    .is_some_and(|c| c.is_fit_space)
                    && self
                        .cur
                        .contributions
                        .iter()
                        .any(|c| c.shaped_cluster && !c.is_fit_space)
                {
                    self.start_new_line(ri, utf16_at(t, char_idx))?;
                }
                let mut chunk_start = 0usize;
                while chunk_start < word.len() {
                    let space_left = self.cur.available - self.cur.width + WRAP_SLACK_PX;
                    let remaining = &word[chunk_start..];
                    let mut best = if visible_span_width(remaining, t.letter_spacing) <= space_left
                    {
                        remaining.len()
                    } else {
                        max_fitting(remaining, t.letter_spacing, space_left)
                    };
                    if best == 0 {
                        if self.cur.width > 0.0
                            || (t.letter_spacing < 0.0 && !self.cur.contributions.is_empty())
                        {
                            self.start_new_line(ri, utf16_at(t, char_idx + chunk_start))?;
                            continue;
                        }
                        best = 1;
                    }
                    let chunk = &remaining[..best];
                    let chunk_width = span_width(chunk, t.letter_spacing);
                    self.record_text_clusters(ri, chunk, t.letter_spacing);
                    self.cur.width += chunk_width;
                    self.cur.tail_run = ri;
                    self.cur.tail_char = utf16_at(t, char_idx + chunk_start + best);
                    chunk_start += best;
                    if chunk_start < word.len() {
                        self.start_new_line(ri, utf16_at(t, char_idx + chunk_start))?;
                    }
                }
                char_idx = next_break;
                continue;
            }

            let moves_down = self.cur.width > 0.0
                && ((t.letter_spacing < 0.0
                    && self.cur.width > self.cur.available + WRAP_SLACK_PX
                    // A run boundary inside trailing spaces does not end the
                    // overhang, even when the next run uses tighter tracking.
                    && !(self.cur.contributions.last().is_some_and(|c| c.is_fit_space)
                        && word.iter().all(|c| c.is_fit_space)))
                    || (fitting_width > 0.0
                        && !self.keeps_word(wrap_width, shrink_room, carried_room)));
            if moves_down {
                self.start_new_line(ri, utf16_at(t, char_idx))?;
            }
            if next_break == t.chars.len() && wrap_width > fitting_width {
                self.cur.word_room = Some(match carried_room {
                    Some(room) if !moves_down => room,
                    _ => self.room(),
                });
            }
            self.record_text_clusters(ri, word, t.letter_spacing);
            self.cur.width += word_width;
            self.cur.tail_run = ri;
            self.cur.tail_char = utf16_at(t, next_break);
            char_idx = next_break;
        }
        Ok(())
    }

    /// The room R the line would be stretched by if the next word moved down:
    /// the available width less the line's width without its trailing spaces.
    fn room(&self) -> f32 {
        let trailing_spaces: f32 = self
            .cur
            .contributions
            .iter()
            .rev()
            .take_while(|part| part.is_fit_space)
            .map(|part| part.advance)
            .sum();
        self.cur.available - (self.cur.width - trailing_spaces)
    }

    /// Whether a word of visible width `wrap_width` stays on the current line.
    /// It fits at natural spacing, or the line is justified and Word keeps it
    /// by compressing the spaces: the overflow O must stay within the shrink
    /// limit and at most half of R. A word continuing from the previous run
    /// keeps the R measured where it began.
    fn keeps_word(&self, wrap_width: f32, shrink_room: f32, carried_room: Option<f32>) -> bool {
        if self.cur.width + wrap_width - shrink_room <= self.cur.available + WRAP_SLACK_PX {
            return true;
        }
        if !self.p.justify
            || self.cur.width + wrap_width
                - shrink_room
                - (self.cur.space_width + self.cur.ea_space_width.min(self.cur.ea_space_em))
                    * self.p.space_shrink_limit
                > self.cur.available + WRAP_SLACK_PX
        {
            return false;
        }
        let o = self.cur.width + wrap_width - shrink_room - self.cur.available;
        let r = carried_room.unwrap_or_else(|| self.room());
        o <= r / 2.0 + WRAP_SLACK_PX
    }

    /// Accumulates each run's extents above and below the shared baseline.
    fn update_max_font(&mut self, font_size_pt: f32, font: FontId, baseline_shift_px: f32) {
        if self.cur.max_font.is_none() || font_size_pt > self.cur.max_font_size_pt {
            self.cur.max_font_size_pt = font_size_pt;
            self.cur.max_font = Some(font);
        }
        if let Some(line) = self.font_box(font_size_pt, font) {
            self.cur.font_extents.include(line, baseline_shift_px);
        }
    }

    fn font_box(&self, size_pt: f32, font: FontId) -> Option<wm::LineBox> {
        let metrics = self.p.store.line_metrics(font, &self.compat).ok()?;
        Some(wm::single_line_box(
            metrics,
            pt_to_px(size_pt),
            &self.compat,
        ))
    }

    /// Records an unbreakable run (tab, field, image) as a single
    /// contribution spanning one index unit.
    fn record_atomic(
        &mut self,
        run_index: u32,
        start_char: u32,
        end_char: u32,
        advance: f32,
        level: u8,
    ) {
        self.cur.contributions.push(LineContribution {
            run_index,
            start_char,
            end_char,
            advance,
            level,
            logical_order: run_index.saturating_mul(1_000_000),
            shaped_cluster: false,
            compressible_space: false,
            is_fit_space: false,
            ea_space: false,
            may_overflow: false,
            shrink: 0.0,
        });
    }

    fn record_text_clusters(&mut self, run_index: u32, chars: &[CharAdv], spacing: f32) {
        // Plain spaces within one run share a font size.
        if let Some(first) = chars.first()
            && first.content.only_plain_spaces
            && self
                .cur
                .contributions
                .last()
                .is_none_or(|part| part.run_index != run_index)
        {
            self.cur.max_plain_space_start_size_pt = self
                .cur
                .max_plain_space_start_size_pt
                .max(first.font_size_pt);
        }
        for cluster in chars {
            if cluster.content.has_visible_text
                && cluster.font_size_pt > self.cur.max_visible_size_pt
            {
                self.cur.max_visible_size_pt = cluster.font_size_pt;
            }
            let mut compressible_space = false;
            if cluster.is_space {
                let width = cluster.advance_with_spacing(spacing).max(0.0);
                if cluster.ea_space {
                    if self
                        .p
                        .compat
                        .compatibility_mode
                        .is_some_and(|mode| mode >= 15.0)
                        && width >= pt_to_px(cluster.font_size_pt) * 0.5
                    {
                        compressible_space = true;
                        self.cur.ea_space_width += width;
                        self.cur.ea_space_em =
                            self.cur.ea_space_em.max(pt_to_px(cluster.font_size_pt));
                    }
                } else {
                    compressible_space = true;
                    self.cur.space_width += width;
                }
            }
            self.update_max_font(
                cluster.font_size_pt,
                cluster.metrics_font,
                cluster.baseline_shift_px,
            );
            self.cur.shrink_budget += cluster.shrink;
            if cluster.shrink > 0.0 {
                self.cur.shrink_marks += 1;
            }
            self.cur.contributions.push(LineContribution {
                run_index,
                start_char: cluster.utf16_offset,
                end_char: cluster.utf16_offset + cluster.utf16_len,
                advance: cluster.advance_with_spacing(spacing),
                level: cluster.level,
                logical_order: run_index
                    .saturating_mul(1_000_000)
                    .saturating_add(cluster.logical_order),
                shaped_cluster: true,
                compressible_space,
                is_fit_space: cluster.is_fit_space,
                ea_space: cluster.ea_space,
                may_overflow: cluster.may_overflow,
                shrink: cluster.shrink,
            });
        }
    }

    fn line_runs(&self) -> impl Iterator<Item = (usize, &PreparedRun)> {
        let first = self.cur.head_run as usize;
        let last = self.cur.tail_run as usize;
        self.p.prepared[first..self.p.prepared.len().min(last + 1)]
            .iter()
            .enumerate()
            .map(move |(offset, run)| (first + offset, run))
    }

    fn line_clusters<'a>(&self, index: usize, text: &'a PreparedText) -> &'a [CharAdv] {
        let clusters = &text.chars;
        let start = if index == self.cur.head_run as usize {
            clusters.partition_point(|c| c.utf16_offset < self.cur.head_char)
        } else {
            0
        };
        let end = if index == self.cur.tail_run as usize {
            clusters.partition_point(|c| c.utf16_offset < self.cur.tail_char)
        } else {
            clusters.len()
        };
        &clusters[start..end]
    }

    fn visible_size_for_space_filter(&self) -> Option<f32> {
        let mut visible_height = 0.0_f32;
        let mut whitespace_height = 0.0_f32;
        let mut trailing_tabs = false;
        let mut observe = |content: TextContent, size_pt, font| {
            if content.has_nbsp {
                return false;
            }
            if content.has_visible_text || content.has_other_whitespace {
                let height = self
                    .font_box(size_pt, font)
                    .map_or(0.0, |line| line.height());
                if content.has_visible_text {
                    visible_height = visible_height.max(height);
                }
                if content.has_other_whitespace {
                    whitespace_height = whitespace_height.max(height);
                }
            }
            true
        };
        for (index, run) in self.line_runs() {
            match run {
                PreparedRun::Text(text) => {
                    for c in self.line_clusters(index, text) {
                        if (trailing_tabs && !c.content.only_plain_spaces)
                            || !observe(c.content, c.font_size_pt, c.metrics_font)
                        {
                            return None;
                        }
                    }
                }
                // A trailing tab and the formatting spaces after it affect
                // the advance only. A later visible glyph cancels this rule.
                PreparedRun::Tab(_) if index > self.cur.head_run as usize => trailing_tabs = true,
                // A leading tab followed by oversized plain spaces forms a
                // single indentation. Preserve both advances without letting
                // the indentation's font raise the visible text's line box.
                PreparedRun::Tab(tab)
                    if index == self.cur.head_run as usize
                        && tab.font_size_pt > self.cur.max_visible_size_pt
                        && matches!(self.p.prepared.get(index + 1),
                            Some(PreparedRun::Text(text))
                                if text.font_size_pt == tab.font_size_pt
                                    && !text.chars.is_empty()
                                    && text.chars.iter().all(|c| c.content.only_plain_spaces)) => {}
                PreparedRun::Hidden { .. } => {}
                PreparedRun::LineBreak
                | PreparedRun::Field(_)
                | PreparedRun::Tab(_)
                | PreparedRun::InlineImage(_)
                | PreparedRun::OwnLineImage(_)
                | PreparedRun::SkippedImage { .. } => return None,
            }
        }
        (whitespace_height <= visible_height).then_some(self.cur.max_visible_size_pt)
    }

    fn word_grid_rules_apply(&self) -> bool {
        let context = self.p.context;
        context.snap_pitch_px.is_some()
            && !context.in_table_cell
            && !context.has_list_marker
            && context.all_runs_snap
            && self.p.zones.is_empty()
            && self.cur.max_visible_size_pt > 0.0
            && self.cur.max_image_height_px == 0.0
            && self.cur.math_ascent_px == 0.0
            && self.cur.math_depth_px == 0.0
            && match self.rule {
                wm::LineSpacingRule::AtLeast { px } => px > 0.0,
                wm::LineSpacingRule::Auto { .. } => true,
                wm::LineSpacingRule::Exact { .. } => false,
            }
    }

    fn filtered_content_box(&self, word_grid: bool) -> Option<wm::LineBox> {
        if self.p.context.in_table_cell
            || (self.lines.is_empty() && self.p.context.has_list_marker)
            || (!word_grid && !matches!(self.rule, wm::LineSpacingRule::Auto { .. }))
            || self.cur.max_visible_size_pt == 0.0
            || self.cur.max_plain_space_start_size_pt <= self.cur.max_visible_size_pt
        {
            return None;
        }
        let visible_size = self.visible_size_for_space_filter()?;
        let mut extents = FontExtents::default();
        let mut include = |size_pt, font, shift| {
            if let Some(line) = self.font_box(size_pt, font) {
                extents.include(line, shift);
            }
        };
        for (index, run) in self.line_runs() {
            match run {
                PreparedRun::Text(text) if text.chars.is_empty() => {
                    include(text.font_size_pt, text.metrics_font, text.baseline_shift_px);
                }
                PreparedRun::Text(text) => {
                    let clusters = self.line_clusters(index, text);
                    if clusters.iter().all(|c| c.content.only_plain_spaces)
                        && clusters.iter().any(|c| c.font_size_pt > visible_size)
                    {
                        continue;
                    }
                    for c in clusters {
                        include(c.font_size_pt, c.metrics_font, c.baseline_shift_px);
                    }
                }
                _ => {}
            }
        }
        Some(extents.line_box())
    }

    /// Whether the current line may snap: the paragraph carries an active
    /// grid pitch, the spacing rule leaves the height automatic (`auto` —
    /// a pinned `exact` box is fixed regardless of content and an `atLeast`
    /// floor is author-set, so Word snaps neither), and no contributing
    /// run opts out. Lines with no recorded contributions (e.g. only
    /// hidden runs) defer to the paragraph.
    fn line_may_snap(&self) -> bool {
        self.p.context.snap_pitch_px.is_some()
            && match self.rule {
                wm::LineSpacingRule::AtLeast { .. } => self.word_grid_rules_apply(),
                wm::LineSpacingRule::Auto { .. } => {
                    self.p.context.all_runs_snap
                        || self.cur.contributions.iter().all(|part| {
                            self.p
                                .context
                                .runs
                                .get(part.run_index as usize)
                                .is_none_or(|run| run.snap_to_grid != Some(false))
                        })
                }
                wm::LineSpacingRule::Exact { .. } => false,
            }
    }

    fn ruled_box(&self, content: wm::LineBox) -> wm::LineBox {
        match (self.p.context.snap_pitch_px, self.line_may_snap()) {
            (Some(pitch), true) if exact_metrics(&self.compat) => {
                wm::apply_exact_grid_spacing_rule(content, &self.rule, pitch)
            }
            (Some(pitch), true) => wm::apply_grid_spacing_rule(content, &self.rule, pitch),
            _ => wm::apply_spacing_rule(content, &self.rule),
        }
    }

    /// Snap a final (possibly image-grown) line box. Ascent/descent stay
    /// put; the caller grows only the box.
    fn snap_line_height(&self, height: f32) -> f32 {
        match (self.p.context.snap_pitch_px, self.line_may_snap()) {
            (Some(pitch), true) if exact_metrics(&self.compat) => {
                wm::snap_exact_line_height(height, pitch)
            }
            (Some(pitch), true) => wm::snap_line_height(height, pitch),
            _ => height,
        }
    }

    /// Word sizes a line with no font-bearing run from the paragraph mark.
    fn markless_box(&self, size_px: f32) -> wm::LineBox {
        if let Some((font, size_pt)) = self.p.mark_font
            && let Ok(metrics) = self.p.store.line_metrics(font, &self.compat)
        {
            return wm::single_line_box(metrics, pt_to_px(size_pt), &self.compat);
        }
        wm::LineBox {
            ascent: size_px * 0.8,
            descent: size_px * 0.2,
            leading: size_px * (DEFAULT_SINGLE_LINE_RATIO - 1.0),
        }
    }

    /// Closes the current line: resolve typography from its largest font,
    /// apply the spacing rule, let any taller image grow the box, attach
    /// float offsets, segments and skip, and push the row. Advances the
    /// running Y by the *text* height only, so image growth never moves the
    /// next line's float probe.
    fn finalize_line(&mut self) -> Result<(), MeasureError> {
        if self.p.justify {
            let end = self
                .cur
                .contributions
                .iter()
                .rposition(|part| !part.is_fit_space)
                .map_or(0, |i| i + 1);
            let parts = &mut self.cur.contributions[..end];
            let visible_width = parts.iter().map(|part| part.advance).sum::<f32>();
            if visible_width > self.cur.available && self.p.space_shrink_limit > 0.0 {
                let mut remaining = visible_width - self.cur.available;
                for east in [false, true] {
                    if remaining <= 0.0 || (east && self.cur.ea_space_em == 0.0) {
                        break;
                    }
                    let width: f32 = parts
                        .iter()
                        .filter(|p| p.compressible_space && p.ea_space == east)
                        .map(|p| p.advance.max(0.0))
                        .sum();
                    if width <= 0.0 {
                        continue;
                    }
                    // Adjacent East Asian spaces share one em of shrinkable width per line.
                    let limit = if east {
                        width.min(self.cur.ea_space_em)
                    } else {
                        width
                    };
                    let reduction = remaining.min(limit * self.p.space_shrink_limit);
                    for part in parts
                        .iter_mut()
                        .filter(|p| p.compressible_space && p.ea_space == east)
                    {
                        part.advance -= part.advance.max(0.0) / width * reduction;
                    }
                    self.cur.width -= reduction;
                    remaining -= reduction;
                }
            }
        }
        if self.cur.shrink_budget > 0.0 {
            let end = self
                .cur
                .contributions
                .iter()
                .rposition(|part| !part.is_fit_space)
                .map_or(0, |i| i + 1);
            let parts = &mut self.cur.contributions[..end];
            let visible_width = parts.iter().map(|part| part.advance).sum::<f32>();
            let over = visible_width - self.cur.available;
            let budget: f32 = parts.iter().map(|part| part.shrink).sum();
            if over > WRAP_SLACK_PX && budget > 0.0 {
                let (last, rest) = parts.split_last_mut().expect("positive shrink budget");
                // A hanging glyph still needs its advance for the caret,
                // selection and any trailing spaces.
                let hangs = last.may_overflow && last.shrink > 0.0 && over > budget + WRAP_SLACK_PX;
                let compression = if hangs {
                    (over - last.advance).clamp(0.0, (budget - last.shrink).max(0.0))
                } else {
                    over.min(budget)
                };
                let edge = if hangs {
                    0.0
                } else {
                    last.shrink.min(compression)
                };
                last.advance -= edge;
                if compression > edge && budget > last.shrink {
                    let ratio = (compression - edge) / (budget - last.shrink);
                    for part in rest.iter_mut().filter(|part| part.shrink > 0.0) {
                        part.advance -= part.shrink * ratio;
                    }
                }
                self.cur.width -= compression;
            }
        }
        if self.lines.len() >= MAX_LINES {
            return Err(MeasureError::Unsupported(format!(
                "too many lines (> {MAX_LINES})"
            )));
        }
        let size_px = pt_to_px(self.cur.max_font_size_pt);
        let word_grid = self.word_grid_rules_apply();
        let mut content = match self.cur.max_font {
            Some(_) => self
                .filtered_content_box(word_grid)
                .unwrap_or_else(|| self.cur.font_extents.line_box()),
            None => self.markless_box(size_px),
        };
        let text_box = content;
        if self.cur.math_ascent_px > content.ascent {
            content.ascent = self.cur.math_ascent_px;
        }
        if self.cur.math_depth_px > content.descent {
            content.descent = self.cur.math_depth_px;
        }
        let east_asian_grid = word_grid
            && matches!(self.rule, wm::LineSpacingRule::Auto { .. })
            && self.cur.max_font.is_some_and(|font| {
                self.p
                    .store
                    .line_metrics(font, &self.compat)
                    .is_ok_and(|metrics| metrics.east_asian_line_metrics())
            });
        let mut ruled = if east_asian_grid
            || (!word_grid
                && !matches!(self.rule, wm::LineSpacingRule::Auto { line_240ths } if line_240ths <= 240))
        {
            let (_, ruled, _) = spaced_line_box(
                content,
                self.rule,
                self.p.context,
                Some(&self.cur),
                word_grid,
                &self.compat,
            );
            ruled
        } else {
            self.ruled_box(content)
        };
        if self.cur.math_ascent_px > 0.0
            && self.p.context.snap_pitch_px.is_none()
            && matches!(self.rule, wm::LineSpacingRule::Auto { line_240ths } if line_240ths > 240)
        {
            ruled.leading = self.ruled_box(text_box).leading;
        }
        let mut text_line_height = ruled.height();
        let mut ascent = ruled.ascent;
        let mut descent = ruled.descent;
        let mut line_height = text_line_height;

        let image_depth = self.cur.image_depth_px;
        if self.cur.multiple_lowered_drawings
            && self.cur.max_font.is_some()
            && matches!(self.rule, wm::LineSpacingRule::Auto { line_240ths } if line_240ths >= 240)
            && !self.line_may_snap()
        {
            // With multiple lowered drawings the highest top and lowest bottom
            // can belong to different objects. Union their extents with the
            // text at the shared baseline, then add text leading just once.
            ascent = self.cur.max_image_height_px.max(content.ascent);
            descent = image_depth.max(content.descent);
            line_height = ascent + descent + ruled.leading;
        } else if self.cur.max_image_height_px + image_depth > line_height {
            let image_h = self.cur.max_image_height_px;
            let buffer = content.descent;
            descent = buffer;
            let mut centred = true;
            if self.cur.head_run == self.cur.tail_run
                && matches!(
                    self.p.prepared.get(self.cur.head_run as usize),
                    Some(PreparedRun::OwnLineImage(_))
                )
            {
                line_height = image_h + buffer * 2.0;
                ascent = image_h + buffer;
                centred = false;
            } else if self.cur.max_font.is_none() {
                let added = if matches!(self.rule, wm::LineSpacingRule::Auto { .. }) {
                    let line_box = self
                        .p
                        .run_font
                        .and_then(|(font, size_pt)| {
                            let metrics = self.p.store.metrics(font).ok()?;
                            Some(wm::single_line_box(
                                metrics,
                                pt_to_px(size_pt),
                                &self.compat,
                            ))
                        })
                        .unwrap_or(content);
                    (spaced_line_box(
                        line_box,
                        self.rule,
                        self.p.context,
                        Some(&self.cur),
                        false,
                        &self.compat,
                    )
                    .1
                    .height()
                        - self.snap_line_height(line_box.height()))
                    .max(0.0)
                } else {
                    0.0
                };
                descent = self.cur.math_depth_px.max(image_depth);
                line_height = image_h + descent + added;
                ascent = image_h;
            } else {
                // Lowering a picture moves its adjacent text baseline up
                // without resizing the picture or scaling it by line spacing.
                descent += image_depth;
                ascent = image_h.max(content.ascent);
                line_height = ascent + descent;
            }
            content.ascent = content.ascent.max(ascent);
            content.descent = descent;
            content.leading = 0.0;
            let snapped = self.snap_line_height(line_height);
            if centred && self.cur.max_font.is_some() {
                ascent += (snapped - line_height) / 2.0;
            }
            line_height = snapped;
        }

        if self.cur.math_ascent_px > ascent || self.cur.math_depth_px > descent {
            let grow_a = (self.cur.math_ascent_px - ascent).max(0.0);
            let grow_d = (self.cur.math_depth_px - descent).max(0.0);
            ascent += grow_a;
            descent += grow_d;
            line_height += grow_a + grow_d;
        }

        if self.lines.is_empty() && !self.line_may_snap() {
            content.ascent = content.ascent.max(self.cur.max_image_height_px);
            let raise = marker_ascent_raise(self.p.marker_ascent, content, self.rule, line_height);
            if raise > 0.0 {
                ascent += raise;
                line_height += raise;
                text_line_height += raise;
            }
        }

        self.clear_full_width_bands(line_height);

        // Float fields are omitted when unset.
        let segments = match self.cur.segment_zones.as_deref() {
            Some(zones) if !zones.is_empty() => self.create_line_segments(zones),
            _ => None,
        };
        let float_skip_before = (self.pending_float_skip > 0.0).then_some(self.pending_float_skip);
        self.pending_float_skip = 0.0;
        let metadata = if self.p.authoritative_shaping {
            advance_metadata(&self.cur.contributions, self.p.prepared)
        } else {
            AdvanceMetadata::default()
        };

        self.lines.push(TypesetRowOut {
            head_run: self.cur.head_run,
            head_char: self.cur.head_char,
            tail_run: self.cur.tail_run,
            tail_char: self.cur.tail_char,
            width: self.cur.width,
            ascent,
            descent,
            line_height,
            left_offset: (self.cur.left_offset > 0.0).then_some(self.cur.left_offset),
            right_offset: (self.cur.right_offset > 0.0).then_some(self.cur.right_offset),
            segments,
            float_skip_before,
            marker_tab_offset: None,
            inline_list_marker: None,
            run_advances: metadata.run_advances,
            cluster_advances: metadata.cluster_advances,
            bidi_slices: metadata.bidi_slices,
            glyph_runs: metadata.glyph_runs,
        });

        // Float probes advance by text height, excluding image growth.
        self.cumulative_height += text_line_height;
        Ok(())
    }

    /// Drops the closed line below any band its box reaches, taking the
    /// margins it lands in. Narrower room declines: the fill would overflow.
    fn clear_full_width_bands(&mut self, line_height: f32) {
        if self.p.zones.is_empty() {
            return;
        }
        let lead = if self.lines.is_empty() {
            space_before(self.p)
        } else {
            0.0
        };
        let top = float_probe_top(self.p, self.cumulative_height, lead);
        let clear = floats::clear_full_width_band_y(top, line_height + lead, self.p.zones);
        if clear <= top {
            return;
        }
        let skip = clear - top;
        let full = if self.lines.is_empty() {
            self.p.first_line_width
        } else {
            self.p.body_width
        };
        let margins = floats::floating_margins(
            clear + lead - self.p.paragraph_y_offset,
            line_height,
            self.p.zones,
            self.p.paragraph_y_offset,
            full,
        );
        let available = floats::available_width(&margins, full).max(1.0);
        if available + WRAP_SLACK_PX < self.cur.available {
            return;
        }
        self.cumulative_height += skip;
        self.pending_float_skip += skip;
        self.cur.available = available;
        self.cur.left_offset = margins.text_left();
        self.cur.right_offset = margins.right;
        self.cur.segment_zones = margins.segments;
    }

    /// Splits the just-closed line across the zone's strips. One strip — or a
    /// line that fits the first strip within the wrap slack — yields a single
    /// segment covering the whole line. A two-way split needs a line made of
    /// exactly one text run; the cut is the longest cluster prefix fitting the
    /// first strip. Anything else (multiple runs, a non-text run, a degenerate
    /// cut) returns `None` and the line carries no segments.
    fn create_line_segments(
        &self,
        segment_zones: &[FloatSegmentIn],
    ) -> Option<Vec<TypesetRowSegmentOut>> {
        let cur = &self.cur;
        let first = segment_zones.first()?;
        let second = segment_zones.get(1);

        if second.is_none() || cur.width <= first.available_width + WRAP_SLACK_PX {
            return Some(vec![TypesetRowSegmentOut {
                head_run: cur.head_run,
                head_char: cur.head_char,
                tail_run: cur.tail_run,
                tail_char: cur.tail_char,
                left_offset: first.left_offset,
                available_width: first.available_width,
                width: cur.width,
            }]);
        }
        let second = second?;

        if cur.head_run != cur.tail_run {
            return None;
        }
        let PreparedRun::Text(t) = self.p.prepared.get(cur.head_run as usize)? else {
            return None;
        };

        // Character offsets are absolute within the run.
        let start = t.chars.partition_point(|c| c.utf16_offset < cur.head_char);
        let end = t.chars.partition_point(|c| c.utf16_offset < cur.tail_char);
        let chars = &t.chars[start..end];

        let best = max_fitting(chars, t.letter_spacing, first.available_width);
        if best == 0 || best >= chars.len() {
            return None;
        }
        let split_char = chars[best].utf16_offset;

        Some(vec![
            TypesetRowSegmentOut {
                head_run: cur.head_run,
                head_char: cur.head_char,
                tail_run: cur.tail_run,
                tail_char: split_char,
                left_offset: first.left_offset,
                available_width: first.available_width,
                width: span_width(&chars[..best], t.letter_spacing),
            },
            TypesetRowSegmentOut {
                head_run: cur.head_run,
                head_char: split_char,
                tail_run: cur.tail_run,
                tail_char: cur.tail_char,
                left_offset: second.left_offset,
                available_width: second.available_width,
                width: span_width(&chars[best..], t.letter_spacing),
            },
        ])
    }

    /// Closes the current line and opens a fresh one at `(run, char_utf16)`,
    /// hopped past and narrowed by whatever float zones sit at the new Y.
    /// Font tracking resets, so the new line's metrics start from scratch.
    fn start_new_line(&mut self, run: u32, char_utf16: u32) -> Result<(), MeasureError> {
        self.finalize_line()?;
        let estimated = estimated_line_height(self.p);
        let line_top = skip_obstructing_floats(
            self.p,
            estimated,
            0.0,
            self.p.body_width,
            &mut self.cumulative_height,
            &mut self.pending_float_skip,
        );
        let margins = opening_margins(self.p, line_top, self.p.body_width);
        let available = floats::available_width(&margins, self.p.body_width).max(1.0);
        self.cur = LineState {
            head_run: run,
            head_char: char_utf16,
            tail_run: run,
            tail_char: char_utf16,
            width: 0.0,
            space_width: 0.0,
            ea_space_width: 0.0,
            ea_space_em: 0.0,
            word_room: None,
            max_font_size_pt: self.p.default_font_size_pt,
            max_font: None,
            font_extents: FontExtents::default(),
            max_plain_space_start_size_pt: 0.0,
            max_visible_size_pt: 0.0,
            max_image_height_px: 0.0,
            image_depth_px: 0.0,
            multiple_lowered_drawings: false,
            math_ascent_px: 0.0,
            math_depth_px: 0.0,
            available,
            left_offset: margins.text_left(),
            right_offset: margins.right,
            segment_zones: margins.segments,
            contributions: Vec::new(),
            shrink_budget: 0.0,
            shrink_marks: 0,
        };
        Ok(())
    }
}

#[derive(Default)]
struct AdvanceMetadata {
    run_advances: Option<Vec<TypesetRunAdvanceOut>>,
    cluster_advances: Option<Vec<TypesetClusterAdvanceOut>>,
    bidi_slices: Option<Vec<TypesetBidiSliceOut>>,
    glyph_runs: Option<String>,
}

/// The visual slice of one shaped segment the line walk is inside.
struct OpenGlyphRun<'a> {
    text: &'a PreparedText,
    segment: &'a ShapedSegment,
    run_index: u32,
    start_char: u32,
    end_char: u32,
    x_offset: f32,
    advance: f32,
}

impl<'a> OpenGlyphRun<'a> {
    fn open(
        c: &LineContribution,
        (text, segment): (&'a PreparedText, &'a ShapedSegment),
        x_offset: f32,
    ) -> Self {
        Self {
            text,
            segment,
            run_index: c.run_index,
            start_char: c.start_char,
            end_char: c.end_char,
            x_offset,
            advance: c.advance,
        }
    }

    /// Whether `c`, next in visual order, is the following cluster of the
    /// same segment.
    fn continues(&self, c: &LineContribution, segment: &ShapedSegment) -> bool {
        let adjacent = if crate::bidi::level_is_rtl(segment.level) {
            c.end_char == self.start_char
        } else {
            c.start_char == self.end_char
        };
        adjacent && c.run_index == self.run_index && std::ptr::eq(self.segment, segment)
    }

    /// Whether `c` is a cluster of the open run's segment, which spares the
    /// segment search for all but the first cluster of a slice.
    fn covers(&self, c: &LineContribution) -> bool {
        c.shaped_cluster
            && c.run_index == self.run_index
            && (self.segment.utf16_start..self.segment.utf16_end).contains(&c.start_char)
    }

    fn extend(&mut self, c: &LineContribution) {
        self.start_char = self.start_char.min(c.start_char);
        self.end_char = self.end_char.max(c.end_char);
        self.advance += c.advance;
    }

    fn close(self, writer: &mut GlyphRunWriter) {
        writer.push(
            GlyphRunHead {
                run_index: self.run_index,
                start_char: self.start_char,
                end_char: self.end_char,
                font_id: self.segment.font.to_u32(),
                bidi_level: self.segment.level,
                x_offset: self.x_offset,
                advance: self.advance,
            },
            self.text
                .shaped
                .glyphs_in(self.segment, self.start_char, self.end_char),
        );
    }
}

/// The text run and shaped segment a text cluster contribution came from.
fn shaped_segment<'a>(
    prepared: &'a [PreparedRun],
    c: &LineContribution,
) -> Option<(&'a PreparedText, &'a ShapedSegment)> {
    match prepared.get(c.run_index as usize)? {
        PreparedRun::Text(text) if c.shaped_cluster => {
            Some((text, text.shaped.segment_at(c.start_char)?))
        }
        _ => None,
    }
}

/// Reorders a line's contributions visually and derives the advance tables
/// and glyph runs. Cluster, slice and glyph-run x offsets accumulate in
/// visual order; run advances merge contributions that are adjacent
/// *visually* and share a run index, so a run cut by a direction change
/// appears once per visual piece. Glyph runs merge visually adjacent
/// clusters of one shaped segment and carry its measured glyphs.
fn advance_metadata(
    contributions: &[LineContribution],
    prepared: &[PreparedRun],
) -> AdvanceMetadata {
    if contributions.is_empty() {
        return AdvanceMetadata::default();
    }
    let levels: Vec<u8> = contributions.iter().map(|c| c.level).collect();
    let visual = crate::bidi::visual_order_for_levels(&levels);
    let mut runs: Vec<TypesetRunAdvanceOut> = Vec::new();
    let mut clusters = Vec::new();
    let mut slices = Vec::new();
    let mut glyph_runs = GlyphRunWriter::default();
    let mut open: Option<OpenGlyphRun> = None;
    let mut x = 0.0f32;

    for (visual_order, &logical_index) in visual.iter().enumerate() {
        let c = contributions[logical_index];
        let shaped = open
            .as_ref()
            .filter(|run| run.covers(&c))
            .map(|run| (run.text, run.segment))
            .or_else(|| shaped_segment(prepared, &c));
        match open.as_mut() {
            Some(run) if shaped.is_some_and(|(_, segment)| run.continues(&c, segment)) => {
                run.extend(&c)
            }
            _ => {
                if let Some(run) = open.take() {
                    run.close(&mut glyph_runs);
                }
                open = shaped.map(|shaped| OpenGlyphRun::open(&c, shaped, x));
            }
        }
        if c.shaped_cluster {
            clusters.push(TypesetClusterAdvanceOut {
                run_index: c.run_index,
                start_char: c.start_char,
                end_char: c.end_char,
                advance: c.advance,
                x_offset: x,
                bidi_level: c.level,
                logical_order: c.logical_order,
            });
        }
        slices.push(TypesetBidiSliceOut {
            run_index: c.run_index,
            start_char: c.start_char,
            end_char: c.end_char,
            advance: c.advance,
            bidi_level: c.level,
            visual_order: visual_order as u32,
            logical_order: c.logical_order,
        });
        if let Some(last) = runs.last_mut().filter(|last| last.run_index == c.run_index) {
            last.start_char = last.start_char.min(c.start_char);
            last.end_char = last.end_char.max(c.end_char);
            last.advance += c.advance;
            last.logical_order = last.logical_order.min(c.logical_order);
        } else {
            runs.push(TypesetRunAdvanceOut {
                run_index: c.run_index,
                start_char: c.start_char,
                end_char: c.end_char,
                advance: c.advance,
                logical_order: c.logical_order,
            });
        }
        x += c.advance;
    }
    if let Some(run) = open {
        run.close(&mut glyph_runs);
    }

    AdvanceMetadata {
        run_advances: (!runs.is_empty()).then_some(runs),
        cluster_advances: (!clusters.is_empty()).then_some(clusters),
        bidi_slices: (!slices.is_empty()).then_some(slices),
        glyph_runs: glyph_runs.finish(),
    }
}

/// UTF-16 offset of char index `i` (or the run's total length past the end).
/// The widest span no line may break inside, and the paragraph's first span,
/// which always opens the first line. Text splits into words at the same
/// opportunities the filler wraps at, except that a word carries on into the
/// next text run when the two runs meet with no opportunity between them.
/// Fields and images are spans of their own; tabs and line breaks end a span.
pub(super) fn unbreakable_spans(prepared: &[PreparedRun], runs: &[RunIn]) -> (f32, f32) {
    let mut widest = 0.0_f32;
    let mut first: Option<f32> = None;
    let mut close = |width: f32| {
        if width > 0.0 {
            widest = widest.max(width);
            first.get_or_insert(width);
        }
    };
    let mut open: Option<(f32, usize)> = None;
    for (index, run) in prepared.iter().enumerate() {
        let atomic = match run {
            PreparedRun::Text(t) if !t.chars.is_empty() => {
                let carried = match open.take() {
                    Some((width, from)) if runs_join(runs, from, index) => width,
                    Some((width, _)) => {
                        close(width);
                        0.0
                    }
                    None => 0.0,
                };
                let mut start = 0usize;
                for end in t
                    .breaks
                    .iter()
                    .copied()
                    .chain(std::iter::once(t.chars.len()))
                {
                    if end <= start {
                        continue;
                    }
                    let word = &t.chars[start..end];
                    let width = visible_span_width(word, t.letter_spacing)
                        + if start == 0 { carried } else { 0.0 };
                    if end == t.chars.len() && !word.last().is_some_and(|c| c.is_space) {
                        open = Some((width, index));
                    } else {
                        close(width);
                    }
                    start = end;
                }
                continue;
            }
            PreparedRun::Text(_)
            | PreparedRun::Hidden { .. }
            | PreparedRun::SkippedImage { .. } => {
                continue;
            }
            PreparedRun::Field(field) => field.width,
            PreparedRun::InlineImage(image) | PreparedRun::OwnLineImage(image) => image.width,
            PreparedRun::Tab(_) | PreparedRun::LineBreak => 0.0,
        };
        if let Some((width, _)) = open.take() {
            close(width);
        }
        close(atomic);
    }
    if let Some((width, _)) = open {
        close(width);
    }
    (widest, first.unwrap_or(0.0))
}

/// Per prepared run, the visible width of the text after it that continues
/// the word it ends in, up to the next break opportunity, so a word split
/// across runs wraps whole. Empty, hidden and floating-image runs pass
/// through; any other run ends the word.
fn word_continuations(prepared: &[PreparedRun], runs: &[RunIn]) -> Vec<f32> {
    let mut continuations = vec![0.0; prepared.len()];
    let mut next: Option<(usize, f32)> = None;
    for (index, run) in prepared.iter().enumerate().rev() {
        match run {
            PreparedRun::Text(t) if !t.chars.is_empty() => {
                if let Some((after, width)) = next
                    && runs_join(runs, index, after)
                {
                    continuations[index] = width;
                }
                let end = t.breaks.first().copied().unwrap_or(t.chars.len());
                let lead = wrapping_width(&t.chars[..end], t.letter_spacing);
                let carried = if end == t.chars.len() {
                    continuations[index]
                } else {
                    0.0
                };
                let lead = if carried > 0.0 && runs.get(index).is_some_and(|run| run.display_code) {
                    span_width(&t.chars, t.letter_spacing)
                } else {
                    lead
                };
                next = Some((index, lead + carried));
            }
            PreparedRun::Text(_)
            | PreparedRun::Hidden { .. }
            | PreparedRun::SkippedImage { .. } => {}
            _ => next = None,
        }
    }
    continuations
}

/// Whether text run `after` continues the word text run `before` ends in.
fn runs_join(runs: &[RunIn], before: usize, after: usize) -> bool {
    let previous = runs.get(before).and_then(|run| run.text.as_deref());
    let last = previous.and_then(|text| text.chars().next_back());
    let next = runs
        .get(after)
        .and_then(|run| run.text.as_deref())
        .and_then(|text| text.chars().next());
    if next.is_some_and(|ch| ch.is_ascii_alphanumeric())
        && previous.is_some_and(|text| text.ends_with("//") && !text.ends_with("://"))
    {
        return false;
    }
    matches!((last, next), (Some(last), Some(next)) if !crate::line_break::break_allowed_between(last, next))
}

fn utf16_at(t: &PreparedText, i: usize) -> u32 {
    t.chars.get(i).map_or(t.utf16_len, |c| c.utf16_offset)
}

fn wrapping_width(chars: &[CharAdv], letter_spacing: f32) -> f32 {
    let end = chars
        .iter()
        .rposition(|cluster| !cluster.is_fit_space)
        .map_or(0, |i| {
            i + usize::from(!chars[i].may_overflow || chars[i].shrink > 0.0)
        });
    span_width(&chars[..end], letter_spacing)
}

pub(super) fn visible_span_width(chars: &[CharAdv], letter_spacing: f32) -> f32 {
    let end = chars
        .iter()
        .rposition(|cluster| !cluster.is_fit_space)
        .map_or(0, |i| i + 1);
    span_width(&chars[..end], letter_spacing)
}

pub(super) fn span_width(chars: &[CharAdv], letter_spacing: f32) -> f32 {
    chars
        .iter()
        .map(|cluster| cluster.advance_with_spacing(letter_spacing))
        .sum()
}

/// Longest cluster prefix whose width stays within `max_width`, in clusters.
/// The early exit assumes width grows monotonically, which holds for
/// non-negative letter spacing; negative spacing scans the whole span.
fn max_fitting(chars: &[CharAdv], letter_spacing: f32, max_width: f32) -> usize {
    let mut best = 0usize;
    let mut advance = 0.0f32;
    let mut visible = 0.0f32;
    for (k, c) in chars.iter().enumerate() {
        advance += c.advance_with_spacing(letter_spacing);
        if !c.is_fit_space {
            visible = advance;
        }
        if advance <= max_width && visible <= max_width {
            best = k + 1;
        } else if letter_spacing >= 0.0 {
            break;
        }
    }
    best
}

/// Whether line boxes come from exact metrics, which the line-metric
/// experiments do not read.
fn exact_metrics(compat: &wm::CompatFlags) -> bool {
    !compat.gdi_line_metrics && !compat.typo_line_spacing
}

fn to_flags(compat: &CompatIn) -> wm::CompatFlags {
    wm::CompatFlags {
        no_leading: compat.no_leading,
        do_not_expand_shift_return: compat.do_not_expand_shift_return,
        gdi_line_metrics: {
            #[cfg(test)]
            {
                compat.gdi_line_metrics
            }
            #[cfg(not(test))]
            {
                false
            }
        },
        typo_line_spacing: {
            #[cfg(test)]
            {
                compat.typo_line_spacing
            }
            #[cfg(not(test))]
            {
                false
            }
        },
    }
}

/// Maps `w:spacing` onto a line rule, in precedence order: `exact`,
/// `atLeast` (both needing a `line` value), then `lineUnit` `multiplier`,
/// then `px`, else single spacing. A `line` with no recognized unit or rule
/// is ignored, and values are clamped non-negative.
fn rule_from_spacing(spacing: Option<&SpacingIn>) -> wm::LineSpacingRule {
    let single = wm::LineSpacingRule::Auto { line_240ths: 240 };
    let Some(sp) = spacing else {
        return single;
    };
    match (sp.line_rule.as_deref(), sp.line, sp.line_unit.as_deref()) {
        (Some("exact"), Some(l), _) => wm::LineSpacingRule::Exact { px: l.max(0.0) },
        (Some("atLeast"), Some(l), _) => wm::LineSpacingRule::AtLeast { px: l.max(0.0) },
        (_, Some(l), Some("multiplier")) => wm::LineSpacingRule::Auto {
            // DOCX multipliers are w:line/240 (240ths round-trip exactly)
            line_240ths: (f64::from(l) * 240.0).round().clamp(0.0, 24_000_000.0) as u32,
        },
        (_, Some(l), Some("px")) => wm::LineSpacingRule::Exact { px: l.max(0.0) },
        _ => single,
    }
}

/// Tests whether the empty-paragraph line-height floor applies. It reads the
/// *resolved* rule, not the raw `lineRule` string, so `lineUnit: "px"` — which
/// resolves to `exact` — is not floored above the box it asked for.
fn floor_applies(rule: &wm::LineSpacingRule) -> bool {
    !matches!(
        rule,
        wm::LineSpacingRule::Exact { .. } | wm::LineSpacingRule::Auto { line_240ths: 0 }
    )
}

#[cfg(test)]
mod tests {
    //! Non-BMP index safety, proven on the production line filler (the code
    //! that emits `headChar`/`tailChar`). The vendored fixture font is
    //! BMP-only (cmap formats 4/6), so a covered emoji cannot flow through
    //! the full pipeline; these tests drive `fill` with a prepared "a😀b"
    //! run — offsets exactly as `prepare` builds them — and assert the
    //! emitted indices count UTF-16 code units and never land inside the
    //! surrogate pair.

    use super::*;
    use crate::font_store::FontStore;

    #[test]
    fn trailing_mark_retains_its_own_compression_room() {
        assert_eq!(line_shrink(18.0, 3, 6.0, false, false), 14.0);
        assert_eq!(line_shrink(18.0, 3, 6.0, true, false), 18.0);
        assert_eq!(line_shrink(30.0, 5, 6.0, true, false), 18.0);
        assert_eq!(line_shrink(18.0, 3, 0.0, true, false), 9.0);
        assert_eq!(line_shrink(6.0, 1, 6.0, true, false), 6.0);
    }

    #[test]
    fn a_cell_limits_interior_shrink_but_keeps_the_edge_mark() {
        assert_eq!(line_shrink(0.0, 0, 0.0, false, true), 0.0);
        assert_eq!(line_shrink(18.0, 3, 0.0, false, true), 6.0);
        assert_eq!(line_shrink(18.0, 3, 6.0, false, true), 14.0);
        assert_eq!(line_shrink(18.0, 3, 6.0, true, true), 18.0);
    }

    #[test]
    fn usable_shrink_thins_out_as_marks_are_added() {
        assert_eq!(usable_shrink(0.0, 0), 0.0);
        assert!((usable_shrink(6.0, 1) - 6.0).abs() < 1e-4);
        assert!((usable_shrink(12.0, 2) - 8.0).abs() < 1e-4);
        assert!((usable_shrink(24.0, 4) - 9.6).abs() < 1e-4);
    }

    const FIXTURE: &[u8] = include_bytes!("../../tests/fonts/LiberationSans-Regular.ttf");

    /// "a😀b" with 10px per char: offsets 0/1/3, total UTF-16 length 4.
    fn emoji_run(store: &mut FontStore) -> (PreparedRun, FontId) {
        let id = store.register(FIXTURE.to_vec()).unwrap();
        let t = PreparedText {
            chars: vec![
                CharAdv {
                    utf16_offset: 0,
                    utf16_len: 1,
                    source_chars: 1,
                    advance: 10.0,
                    is_space: false,
                    is_fit_space: false,
                    may_overflow: false,
                    ea_space: false,
                    content: TextContent::from_chars("a".chars()),
                    level: 0,
                    logical_order: 0,
                    font_size_pt: 12.0,
                    metrics_font: id,
                    baseline_shift_px: 0.0,
                    shrink: 0.0,
                    auto_space_after: 0.0,
                },
                CharAdv {
                    utf16_offset: 1,
                    utf16_len: 2,
                    source_chars: 1,
                    advance: 10.0,
                    is_space: false,
                    is_fit_space: false,
                    may_overflow: false,
                    ea_space: false,
                    content: TextContent::from_chars("😀".chars()),
                    level: 0,
                    logical_order: 1,
                    font_size_pt: 12.0,
                    metrics_font: id,
                    baseline_shift_px: 0.0,
                    shrink: 0.0,
                    auto_space_after: 0.0,
                },
                CharAdv {
                    utf16_offset: 3,
                    utf16_len: 1,
                    source_chars: 1,
                    advance: 10.0,
                    is_space: false,
                    is_fit_space: false,
                    may_overflow: false,
                    ea_space: false,
                    content: TextContent::from_chars("b".chars()),
                    level: 0,
                    logical_order: 2,
                    font_size_pt: 12.0,
                    metrics_font: id,
                    baseline_shift_px: 0.0,
                    shrink: 0.0,
                    auto_space_after: 0.0,
                },
            ],
            shaped: Default::default(),
            utf16_len: 4,
            breaks: vec![],
            letter_spacing: 0.0,
            font_size_pt: 12.0,
            metrics_font: id,
            baseline_shift_px: 0.0,
        };
        (PreparedRun::Text(t), id)
    }

    fn fill_at(width: f32, prepared: &[PreparedRun]) -> Vec<TypesetRowOut> {
        let compat = CompatIn::default();
        fill(FillParams {
            justify: false,
            space_shrink_limit: 0.25,
            store: &{
                let mut s = FontStore::new();
                s.register(FIXTURE.to_vec()).unwrap();
                s
            },
            prepared,
            context: &ParagraphContext {
                runs: &[],
                in_table_cell: false,
                has_list_marker: false,
                snap_pitch_px: None,
                all_runs_snap: true,
            },
            spacing: None,
            body_width: width,
            first_line_width: width,
            default_font_size_pt: 12.0,
            mark_font: None,
            run_font: None,
            marker_ascent: None,
            compat: &compat,
            tabs: &[],
            default_tab_twips: tabs::DEFAULT_TAB_INTERVAL_TWIPS,
            indent_left_px: 0.0,
            first_line_offset_px: 0.0,
            zones: &[],
            paragraph_y_offset: 0.0,
            authoritative_shaping: false,
        })
        .unwrap()
        .lines
    }

    fn spaced_run(parts: &[(&str, f32)], spacing: f32, font: FontId) -> PreparedRun {
        let mut offset = 0;
        let chars: Vec<_> = parts
            .iter()
            .enumerate()
            .map(|(index, &(text, advance))| {
                let utf16_len = text.encode_utf16().count() as u32;
                let cluster = CharAdv {
                    utf16_offset: offset,
                    utf16_len,
                    source_chars: text.chars().count() as u32,
                    advance,
                    is_space: text == " ",
                    is_fit_space: text == " ",
                    may_overflow: false,
                    ea_space: false,
                    content: TextContent::from_chars(text.chars()),
                    level: 0,
                    logical_order: index as u32,
                    font_size_pt: 12.0,
                    metrics_font: font,
                    baseline_shift_px: 0.0,
                    shrink: 0.0,
                    auto_space_after: 0.0,
                };
                offset += utf16_len;
                cluster
            })
            .collect();
        let source: String = parts.iter().map(|(text, _)| *text).collect();
        let breaks = crate::line_break::break_opportunities(&source)
            .into_iter()
            .filter(|boundary| boundary.byte_index > 0 && boundary.byte_index < source.len())
            .filter_map(|boundary| {
                let utf16 = source[..boundary.byte_index].encode_utf16().count() as u32;
                chars
                    .iter()
                    .position(|cluster| cluster.utf16_offset == utf16)
            })
            .collect();
        PreparedRun::Text(PreparedText {
            chars,
            shaped: Default::default(),
            utf16_len: offset,
            breaks,
            letter_spacing: spacing,
            font_size_pt: 12.0,
            metrics_font: font,
            baseline_shift_px: 0.0,
        })
    }

    #[test]
    fn spaced_lines_fit_visible_width_and_place_each_source_character_once() {
        let mut store = FontStore::new();
        let font = store.register(FIXTURE.to_vec()).unwrap();
        let cases: &[&[(&str, f32)]] = &[
            &[("W", 10.0), (" ", 1.0)],
            &[("W", 10.0), ("i", 1.0), (" ", 1.0), (" ", 1.0)],
            &[("W", 10.0), ("\u{200b}", 0.0), ("i", 1.0), (" ", 1.0)],
            &[("W", 10.0), ("i\u{301}", 1.0), ("W", 10.0), (" ", 1.0)],
            &[("\u{200b}", 0.0), ("i\u{301}", 1.0), ("W", 10.0)],
            &[("W", 10.0), (" ", 1.0), ("i\u{301}", 1.0), (" ", 1.0)],
            &[("W", 10.0), (" ", 1.0), ("\u{200b}", 0.0), ("W", 10.0)],
        ];
        for parts in cases {
            for spacing in [-3.0, -2.0, -1.0, 0.0, 1.0, 2.0, 3.0] {
                for available in [1.0, 2.0, 5.0, 7.0, 10.0, 13.0, 20.0] {
                    let run = spaced_run(parts, spacing, font);
                    let PreparedRun::Text(text) = &run else {
                        unreachable!()
                    };
                    let lines = fill_at(available, std::slice::from_ref(&run));
                    let mut next = 0;
                    for line in lines {
                        assert_eq!((line.head_run, line.tail_run), (0, 0));
                        assert_eq!(line.head_char, next);
                        let start = text
                            .chars
                            .partition_point(|c| c.utf16_offset < line.head_char);
                        let end = text
                            .chars
                            .partition_point(|c| c.utf16_offset < line.tail_char);
                        let clusters = &text.chars[start..end];
                        assert!(!clusters.is_empty());
                        assert_eq!(clusters[0].utf16_offset, line.head_char);
                        let last = clusters.last().unwrap();
                        assert_eq!(last.utf16_offset + last.utf16_len, line.tail_char);
                        let visible = visible_span_width(clusters, spacing);
                        assert!(
                            visible <= available + WRAP_SLACK_PX || clusters.len() == 1,
                            "{parts:?}, spacing {spacing}, available {available}, visible {visible}"
                        );
                        next = line.tail_char;
                    }
                    assert_eq!(next, text.utf16_len);
                }
            }
        }
    }

    #[test]
    fn nonpositive_word_wraps_after_an_indivisible_overflow() {
        let mut store = FontStore::new();
        let font = store.register(FIXTURE.to_vec()).unwrap();
        let runs = [
            spaced_run(&[("W", 10.0)], 0.0, font),
            spaced_run(&[("\u{200b}", 0.0)], 0.0, font),
        ];
        assert_eq!(fill_at(5.0, &runs).len(), 1);
        for spacing in [-3.0, -1.0] {
            let runs = [
                spaced_run(&[("W", 10.0)], spacing, font),
                spaced_run(&[("\u{200b}", 0.0)], spacing, font),
            ];
            let lines = fill_at(5.0, &runs);
            assert_eq!(lines.len(), 2);
            assert_eq!((lines[0].head_run, lines[0].tail_run), (0, 0));
            assert_eq!((lines[1].head_run, lines[1].tail_run), (1, 1));
            assert_eq!((lines[0].head_char, lines[0].tail_char), (0, 1));
            assert_eq!((lines[1].head_char, lines[1].tail_char), (0, 1));
        }
    }

    #[test]
    fn hard_break_never_splits_a_surrogate_pair() {
        let mut store = FontStore::new();
        let (run, _) = emoji_run(&mut store);
        // 12px per line: one char each. Cut points must be 1 and 3 — a
        // UTF-16-blind splitter would emit 2 (inside the surrogate pair).
        let lines = fill_at(12.0, std::slice::from_ref(&run));
        let spans: Vec<(u32, u32)> = lines.iter().map(|l| (l.head_char, l.tail_char)).collect();
        assert_eq!(spans, vec![(0, 1), (1, 3), (3, 4)]);
    }

    #[test]
    fn tail_char_counts_utf16_units_not_chars() {
        let mut store = FontStore::new();
        let (run, _) = emoji_run(&mut store);
        // 25px fits two glyphs: the cut after "a😀" is UTF-16 offset 3, not
        // char count 2.
        let lines = fill_at(25.0, std::slice::from_ref(&run));
        let spans: Vec<(u32, u32)> = lines.iter().map(|l| (l.head_char, l.tail_char)).collect();
        assert_eq!(spans, vec![(0, 3), (3, 4)]);
    }

    #[test]
    fn forced_minimum_one_char_takes_the_whole_pair() {
        let mut store = FontStore::new();
        let (run, _) = emoji_run(&mut store);
        // Nothing fits (5px < any glyph): min-1-char lines, and the forced
        // char is the whole emoji (span 1..3), never half of it.
        let lines = fill_at(5.0, std::slice::from_ref(&run));
        let spans: Vec<(u32, u32)> = lines.iter().map(|l| (l.head_char, l.tail_char)).collect();
        assert_eq!(spans, vec![(0, 1), (1, 3), (3, 4)]);
    }

    #[test]
    fn inline_math_and_taller_picture_preserves_equation_depth() {
        let runs = [
            PreparedRun::InlineImage(PreparedImage {
                width: 30.0,
                height: 30.0,
                dist_top: 0.0,
                dist_bottom: 0.0,
                depth: Some(12.0),
                bidi_level: 0,
            }),
            PreparedRun::InlineImage(PreparedImage {
                width: 40.0,
                height: 80.0,
                dist_top: 0.0,
                dist_bottom: 0.0,
                depth: None,
                bidi_level: 0,
            }),
        ];
        let lines = fill_at(200.0, &runs);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].ascent, 80.0);
        assert_eq!(lines[0].descent, 12.0);
        assert!(lines[0].line_height >= 92.0);
    }
}
