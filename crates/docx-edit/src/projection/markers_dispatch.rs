use std::collections::{BTreeMap, BTreeSet, HashMap};

use docx_parse::BlockContent;
use docx_parse::comments::Comment;
use docx_parse::formatting::TextFormatting;
use docx_parse::inline::{
    BookmarkEnd, BookmarkEndType, BookmarkStart, BookmarkStartType, ContentPosition, InlineNode,
    Run, RunContent, RunPropertyChange, RunType,
};
use docx_parse::paragraph::{
    CommentRange as DocxCommentRange, Paragraph, ParagraphContent, ParagraphPropertyChange,
    TrackedChangeInfo,
};
use docx_parse::serializer::xml_writer::js_number;
use serde_json::Value;
use yrs::Any;

use super::boundaries::{Boundary, BoundaryKind, insert_boundaries, paragraph_content_length};
use super::{
    Attrs, Lowered, LoweringInput, ProjectionContext, ProjectionError, ProjectionFamily,
    ProjectionHooks, ProjectionRevisionIds, StoryPosition, attr_string, json_value, runs,
};
use crate::save::revision_ids::{SaveRevisionIds, js_space};
use crate::{ParagraphProperties, SegmentContent, StorySegment};

pub(super) struct Hooks;
pub(super) const MARKS: &[&str] = &["ins", "del"];

#[derive(Clone)]
struct StoryCommentRange {
    id: f64,
    start: usize,
    end: usize,
}

#[derive(Clone)]
struct ReferenceRunMeta {
    formatting: Option<TextFormatting>,
    property_changes: Option<Vec<RunPropertyChange>>,
}

#[derive(Default)]
pub(super) struct StoryData {
    raw_mark_offsets: Vec<usize>,
    comment_ranges: Vec<StoryCommentRange>,
    reference_runs: HashMap<u64, ReferenceRunMeta>,
}

impl StoryData {
    pub(super) fn has_raw_marks_in_range(&self, start: usize, end: usize) -> bool {
        self.raw_mark_offsets[self
            .raw_mark_offsets
            .partition_point(|offset| *offset < start)..]
            .first()
            .is_some_and(|offset| *offset <= end)
    }
}

struct BookmarkMeta {
    name: Option<String>,
    col_first: Option<f64>,
    col_last: Option<f64>,
    raw_offset: f64,
}

fn bookmark_boundaries(
    props: Option<&ParagraphProperties>,
    content: &[ParagraphContent],
) -> Vec<Boundary<BookmarkMeta>> {
    let Some(Any::Array(entries)) = props.and_then(|props| props.values.get("bookmarks")) else {
        return Vec::new();
    };
    let content_len: usize = content.iter().map(paragraph_content_length).sum();
    let mut result = Vec::new();
    for raw in entries.iter() {
        let Any::Map(bookmark) = raw else { continue };
        let Some(id) = bookmark.get("id").and_then(crate::bridge::any_number) else {
            continue;
        };
        let raw_offset = bookmark
            .get("offset")
            .and_then(crate::bridge::any_number)
            .unwrap_or(0.0);
        let offset = if raw_offset >= 0.0 {
            raw_offset as usize
        } else {
            0
        };
        let name = match bookmark.get("name") {
            Some(Any::String(name)) => Some(name.to_string()),
            _ => None,
        };
        let col_first = bookmark.get("colFirst").and_then(crate::bridge::any_number);
        let col_last = bookmark.get("colLast").and_then(crate::bridge::any_number);
        match bookmark.get("kind") {
            Some(Any::String(kind)) if kind.as_ref() == "start" => result.push(Boundary {
                id,
                kind: BoundaryKind::Start,
                offset,
                data: BookmarkMeta {
                    name,
                    col_first,
                    col_last,
                    raw_offset,
                },
            }),
            Some(Any::String(kind)) if kind.as_ref() == "end" => result.push(Boundary {
                id,
                kind: BoundaryKind::End,
                offset,
                data: BookmarkMeta {
                    name,
                    col_first,
                    col_last,
                    raw_offset,
                },
            }),
            _ => {
                result.push(Boundary {
                    id,
                    kind: BoundaryKind::Start,
                    offset: 0,
                    data: BookmarkMeta {
                        name: name.clone(),
                        col_first,
                        col_last,
                        raw_offset: 0.0,
                    },
                });
                result.push(Boundary {
                    id,
                    kind: BoundaryKind::End,
                    offset: content_len,
                    data: BookmarkMeta {
                        name,
                        col_first,
                        col_last,
                        raw_offset: content_len as f64,
                    },
                });
            }
        }
    }
    result
}

fn make_bookmark_marker(boundary: &Boundary<BookmarkMeta>) -> ParagraphContent {
    let position = Some(ContentPosition {
        offset: Some(boundary.data.raw_offset),
    });
    match boundary.kind {
        BoundaryKind::Start => ParagraphContent::Inline(InlineNode::BookmarkStart(BookmarkStart {
            node_type: BookmarkStartType::BookmarkStart,
            id: boundary.id,
            name: boundary.data.name.clone().unwrap_or_default(),
            col_first: boundary.data.col_first,
            col_last: boundary.data.col_last,
            position,
        })),
        BoundaryKind::End => ParagraphContent::Inline(InlineNode::BookmarkEnd(BookmarkEnd {
            node_type: BookmarkEndType::BookmarkEnd,
            id: boundary.id,
            position,
        })),
    }
}

fn make_comment_marker(boundary: &Boundary<()>) -> ParagraphContent {
    ParagraphContent::CommentRange(DocxCommentRange {
        node_type: match boundary.kind {
            BoundaryKind::Start => "commentRangeStart".to_owned(),
            BoundaryKind::End => "commentRangeEnd".to_owned(),
        },
        id: boundary.id,
        offset: None,
    })
}

fn collect_reference_runs(blocks: &[BlockContent], out: &mut HashMap<u64, ReferenceRunMeta>) {
    fn visit_inlines(nodes: &[InlineNode], out: &mut HashMap<u64, ReferenceRunMeta>) {
        for node in nodes {
            match node {
                InlineNode::Run(run) => {
                    for entry in &run.content {
                        if let RunContent::CommentReference { id: Some(id) } = entry {
                            out.entry(id.to_bits()).or_insert_with(|| ReferenceRunMeta {
                                formatting: run.formatting.clone(),
                                property_changes: run.property_changes.clone(),
                            });
                        }
                    }
                }
                InlineNode::Hyperlink(link) => {
                    visit_inlines(&link.children, out);
                    if let Some(structured) = &link.structured_children {
                        visit_inlines(structured, out);
                    }
                }
                InlineNode::InlineSdt(sdt) => visit_inlines(&sdt.content, out),
                InlineNode::Tracked(tracked) => visit_inlines(&tracked.content, out),
                _ => {}
            }
        }
    }
    for block in blocks {
        match block {
            BlockContent::Paragraph(paragraph) => {
                for entry in &paragraph.content {
                    match entry {
                        ParagraphContent::Inline(node) => {
                            visit_inlines(std::slice::from_ref(node), out)
                        }
                        ParagraphContent::Tracked(tracked) => visit_inlines(&tracked.content, out),
                        _ => {}
                    }
                }
            }
            BlockContent::BlockSdt(sdt) => collect_reference_runs(&sdt.content, out),
            BlockContent::Table(table) => {
                for row in &table.rows {
                    for cell in &row.cells {
                        collect_reference_runs(&cell.content, out);
                    }
                }
            }
            BlockContent::RawXml(_) => {}
        }
    }
}

fn restore_comment_references(
    paragraph: &mut Paragraph,
    reference_runs: &HashMap<u64, ReferenceRunMeta>,
    comments: &[Comment],
    has_comment_reference_style: bool,
) {
    let mut held: BTreeSet<u64> = BTreeSet::new();
    for child in &mut paragraph.content {
        if let ParagraphContent::Inline(InlineNode::Run(run)) = child {
            for entry in &run.content {
                if let RunContent::CommentReference { id: Some(id) } = entry {
                    let bits = id.to_bits();
                    held.insert(bits);
                    if let Some(source) = reference_runs.get(&bits) {
                        run.formatting = source.formatting.clone();
                        run.property_changes = source.property_changes.clone();
                    }
                }
            }
        }
    }
    let has_unheld_end = paragraph.content.iter().any(|child| {
        matches!(
            child,
            ParagraphContent::CommentRange(range)
                if range.node_type == "commentRangeEnd" && !held.contains(&range.id.to_bits())
        )
    });
    if !has_unheld_end {
        return;
    }
    let comment_parents: HashMap<u64, f64> = comments
        .iter()
        .filter_map(|c| c.parent_id.map(|parent| (c.id.to_bits(), parent)))
        .collect();
    let old = std::mem::take(&mut paragraph.content);
    let mut next = Vec::with_capacity(old.len());
    for child in old {
        let maybe_id = match &child {
            ParagraphContent::CommentRange(range)
                if range.node_type == "commentRangeEnd" && !held.contains(&range.id.to_bits()) =>
            {
                Some(range.id)
            }
            _ => None,
        };
        next.push(child);
        let Some(id) = maybe_id else {
            continue;
        };
        let Some(&parent) = comment_parents.get(&id.to_bits()) else {
            continue;
        };
        let mut seen = BTreeSet::from([id.to_bits()]);
        let mut cursor = Some(parent);
        let mut source_meta: Option<&ReferenceRunMeta> = None;
        while let Some(curr) = cursor {
            if !seen.insert(curr.to_bits()) {
                break;
            }
            if let Some(meta) = reference_runs.get(&curr.to_bits()) {
                source_meta = Some(meta);
                break;
            }
            cursor = comment_parents.get(&curr.to_bits()).copied();
        }
        let formatting = if has_comment_reference_style {
            let mut fmt = source_meta
                .and_then(|m| m.formatting.clone())
                .unwrap_or_default();
            fmt.style_id = Some("CommentReference".to_owned());
            Some(fmt)
        } else {
            source_meta.and_then(|m| m.formatting.clone())
        };
        held.insert(id.to_bits());
        next.push(runs::inline(Run {
            node_type: RunType::Run,
            formatting,
            property_changes: None,
            content: vec![RunContent::CommentReference { id: Some(id) }],
            direction_scopes: Vec::new(),
        }));
    }
    paragraph.content = next;
}

impl ProjectionHooks for Hooks {
    fn family(&self) -> ProjectionFamily {
        ProjectionFamily::Markers
    }

    fn lower(
        &self,
        _context: &mut ProjectionContext<'_, '_>,
        _story: &mut StoryPosition<'_>,
        input: LoweringInput<'_>,
    ) -> Result<Lowered, ProjectionError> {
        if input.kind == "field"
            && attr_string(input.payload, "modelKind") == Some("commentReference")
        {
            let id = input
                .payload
                .get("commentId")
                .and_then(crate::bridge::any_number);
            return Ok(Lowered::Inline(vec![runs::inline(Run {
                node_type: RunType::Run,
                formatting: None,
                property_changes: None,
                content: vec![RunContent::CommentReference { id }],
                direction_scopes: Vec::new(),
            })]));
        }
        Ok(Lowered::Deferred)
    }

    fn setup_story(
        &self,
        context: &mut ProjectionContext<'_, '_>,
        story: &mut StoryPosition<'_>,
        _segments: &[StorySegment],
    ) -> Result<(), ProjectionError> {
        story.state.markers.comment_ranges.clear();
        for comment in context.package_comments {
            let session_id = context
                .comment_session_ids
                .and_then(|map| map.get(&comment.id.to_bits()))
                .cloned()
                .unwrap_or_else(|| js_number(comment.id));
            let Ok(anchors) = context.doc.resolve_comment(&session_id) else {
                continue;
            };
            let mut min_start: Option<usize> = None;
            let mut max_end: Option<usize> = None;
            for anchor in anchors {
                if anchor.story != story.id {
                    continue;
                }
                let start = anchor.start as usize;
                let end = anchor.end as usize;
                min_start = Some(min_start.map_or(start, |m| m.min(start)));
                max_end = Some(max_end.map_or(end, |m| m.max(end)));
            }
            if let (Some(start), Some(end)) = (min_start, max_end) {
                story.state.markers.comment_ranges.push(StoryCommentRange {
                    id: comment.id,
                    start,
                    end,
                });
            }
        }
        story.state.markers.reference_runs.clear();
        collect_reference_runs(
            &context.source.blocks,
            &mut story.state.markers.reference_runs,
        );
        story.state.markers.raw_mark_offsets = context.markers.raw_offsets(context.txn, story.id);
        if context.source.has_revision_ranges {
            story
                .result
                .defer(self.family(), "revisions", story.id, None);
        }
        Ok(())
    }

    fn wrap(
        &self,
        _context: &mut ProjectionContext<'_, '_>,
        story: &mut StoryPosition<'_>,
        segment: &StorySegment,
        _content: &mut Lowered,
    ) -> Result<(), ProjectionError> {
        if matches!(segment.content, SegmentContent::Text(_)) {
            return Ok(());
        }
        for kind in MARKS
            .iter()
            .copied()
            .filter(|kind| super::story::has_mark(segment, kind))
        {
            story.defer_here(self.family(), kind);
        }
        Ok(())
    }

    fn finish_paragraph(
        &self,
        context: &mut ProjectionContext<'_, '_>,
        story: &mut StoryPosition<'_>,
        props: Option<&ParagraphProperties>,
        source: Option<&Paragraph>,
        paragraph: &mut Paragraph,
    ) -> Result<(), ProjectionError> {
        let index = Some(story.state.paragraph_index);
        let live = |kind| {
            props
                .and_then(|props| props.values.get(kind))
                .is_some_and(|value| match value {
                    Any::Null | Any::Undefined => false,
                    Any::Array(entries) => !entries.is_empty(),
                    _ => true,
                })
        };
        for (kind, insertion, marker, retained) in [
            (
                "pPrIns",
                true,
                &mut paragraph.p_pr_ins,
                source.and_then(|source| source.p_pr_ins.as_ref()),
            ),
            (
                "pPrDel",
                false,
                &mut paragraph.p_pr_del,
                source.and_then(|source| source.p_pr_del.as_ref()),
            ),
        ] {
            let value = props.and_then(|props| props.values.get(kind));
            *marker = tracked_info(
                value,
                mapped_revision_id(&context.input.revision_ids, value, insertion),
                &mut story.result.session_revision_placeholders,
                context.save_revision_ids.as_deref_mut(),
            );
            if marker.is_none() && live(kind) {
                story.defer_here(self.family(), kind);
                *marker = retained.cloned();
            }
        }
        paragraph.property_changes = paragraph_property_changes(context, story, props)?;
        paragraph
            .content
            .retain(|entry| !matches!(entry.node_type(), "bookmarkStart" | "bookmarkEnd"));
        let bookmarks = bookmark_boundaries(props, &paragraph.content);
        if !bookmarks.is_empty() {
            let content = std::mem::take(&mut paragraph.content);
            paragraph.content = insert_boundaries(content, bookmarks, make_bookmark_marker);
        }
        if !story.state.markers.comment_ranges.is_empty() {
            let mut comment_boundaries = Vec::new();
            for range in &story.state.markers.comment_ranges {
                if range.start >= story.state.paragraph_start && range.start <= story.state.offset {
                    comment_boundaries.push(Boundary {
                        id: range.id,
                        kind: BoundaryKind::Start,
                        offset: range.start.saturating_sub(story.state.inline_start),
                        data: (),
                    });
                }
                if range.end >= story.state.paragraph_start && range.end <= story.state.offset {
                    comment_boundaries.push(Boundary {
                        id: range.id,
                        kind: BoundaryKind::End,
                        offset: range.end.saturating_sub(story.state.inline_start),
                        data: (),
                    });
                }
            }
            if !comment_boundaries.is_empty() {
                let content = std::mem::take(&mut paragraph.content);
                paragraph.content =
                    insert_boundaries(content, comment_boundaries, make_comment_marker);
            }
        }
        restore_comment_references(
            paragraph,
            &story.state.markers.reference_runs,
            context.package_comments,
            context.has_comment_reference_style,
        );
        if story.state.markers.raw_mark_offsets[story
            .state
            .markers
            .raw_mark_offsets
            .partition_point(|offset| *offset < story.state.paragraph_start)..]
            .first()
            .is_some_and(|offset| *offset <= story.state.offset)
            || source.is_some_and(|source| {
                source
                    .content
                    .iter()
                    .any(|inline| inline.node_type() == "rawXml")
            })
        {
            story
                .result
                .defer(self.family(), "rawInline", story.id, index);
        }
        Ok(())
    }
}

pub(super) fn any_revision_id(value: &Any) -> f64 {
    match value {
        Any::Number(id) if id.is_finite() => *id,
        Any::BigInt(id) => *id as f64,
        Any::String(id) => parse_js_number(id).unwrap_or_else(|| fnv53(id) as f64),
        _ => 0.0,
    }
}

fn normalize_change_info(
    change: &mut Value,
    placeholders: &mut BTreeSet<u64>,
    save_ids: Option<&mut SaveRevisionIds>,
) {
    let Some(obj) = change.as_object_mut() else {
        return;
    };
    let Some(info) = obj.get("info").and_then(Value::as_object) else {
        return;
    };
    let id = info
        .get("revisionId")
        .or_else(|| info.get("id"))
        .and_then(Value::as_str);
    let Some(id) = id else { return };
    if parse_js_number(id).is_some() {
        return;
    }
    let author = info
        .get("author")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("Unknown")
        .to_owned();
    let date = info
        .get("date")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let (placeholder, number) = if let Some(save_ids) = save_ids {
        save_ids.placeholder(id)
    } else {
        let placeholder = fnv53(id);
        (placeholder, placeholder as f64)
    };
    placeholders.insert(placeholder);
    let mut normalized = serde_json::Map::new();
    normalized.insert("id".to_owned(), serde_json::json!(number));
    normalized.insert("author".to_owned(), Value::String(author));
    if let Some(date) = date {
        normalized.insert("date".to_owned(), Value::String(date));
    }
    obj.insert("info".to_owned(), Value::Object(normalized));
}

pub(super) fn run_property_changes(
    context: &mut ProjectionContext<'_, '_>,
    story: &mut StoryPosition<'_>,
    paragraph_attrs: &Attrs,
    attributes: &Attrs,
    source: Option<&TextFormatting>,
) -> Result<Option<Vec<RunPropertyChange>>, ProjectionError> {
    let Some(Any::Array(entries)) = attributes.get("rPrChange") else {
        return Ok(None);
    };
    if entries.is_empty() {
        return Ok(None);
    }
    let mut changes = Vec::with_capacity(entries.len());
    for entry in entries.iter() {
        let mut value = json_value(entry)?;
        if let Some(obj) = value.as_object_mut() {
            obj.entry("type".to_owned())
                .or_insert_with(|| Value::String("runPropertyChange".to_owned()));
            let generated = obj
                .get("info")
                .and_then(|info| info.get("id"))
                .and_then(Value::as_str)
                .is_some_and(|id| parse_js_number(id).is_none());
            if generated
                && let Some(prev) = obj.get("previousAttributes").and_then(Value::as_object)
            {
                let formatted = runs::make_run_formatting(
                    context,
                    &story.state,
                    paragraph_attrs,
                    prev,
                    source,
                )?;
                let formatted_val = match formatted {
                    Some(fmt) => json_value(&fmt)?,
                    None => Value::Object(serde_json::Map::new()),
                };
                obj.insert("previousFormatting".to_owned(), formatted_val);
            }
            normalize_change_info(
                &mut value,
                &mut story.result.session_revision_placeholders,
                context.save_revision_ids.as_deref_mut(),
            );
        }
        changes.push(serde_json::from_value::<RunPropertyChange>(value)?);
    }
    Ok(Some(changes))
}

fn paragraph_property_changes(
    context: &mut ProjectionContext<'_, '_>,
    story: &mut StoryPosition<'_>,
    props: Option<&ParagraphProperties>,
) -> Result<Option<Vec<ParagraphPropertyChange>>, ProjectionError> {
    let Some(Any::Array(entries)) = props.and_then(|props| props.values.get("pPrChange")) else {
        return Ok(None);
    };
    if entries.is_empty() {
        return Ok(None);
    }
    let mut changes = Vec::with_capacity(entries.len());
    for entry in entries.iter() {
        let mut value = json_value(entry)?;
        normalize_change_info(
            &mut value,
            &mut story.result.session_revision_placeholders,
            context.save_revision_ids.as_deref_mut(),
        );
        changes.push(serde_json::from_value::<ParagraphPropertyChange>(value)?);
    }
    Ok(Some(changes))
}

pub(super) fn revision_id(value: &HashMap<String, Any>) -> Option<&Any> {
    let field = |key| {
        value
            .get(key)
            .filter(|value| !matches!(value, Any::Null | Any::Undefined))
    };
    field("revisionId").or_else(|| field("id"))
}

pub(super) fn mapped_revision_id(
    revision_ids: &BTreeMap<String, ProjectionRevisionIds>,
    value: Option<&Any>,
    insertion: bool,
) -> Option<f64> {
    let Some(Any::Map(value)) = value else {
        return None;
    };
    match revision_id(value) {
        Some(Any::String(id)) => revision_ids.get(id.as_ref()).and_then(|ids| {
            if insertion {
                ids.insertion
            } else {
                ids.deletion
            }
        }),
        _ => None,
    }
}

/// The change info a revision mark carries; a session revision gets a placeholder id unless `mapped`.
pub(super) fn tracked_info(
    value: Option<&Any>,
    mapped: Option<f64>,
    placeholders: &mut BTreeSet<u64>,
    save_ids: Option<&mut SaveRevisionIds>,
) -> Option<TrackedChangeInfo> {
    let Some(Any::Map(value)) = value else {
        return None;
    };
    let field = |key: &str| {
        value
            .get(key)
            .filter(|value| !matches!(value, Any::Null | Any::Undefined))
    };
    let text = |key: &str| match field(key) {
        Some(Any::String(text)) if !text.is_empty() => Some(text.to_string()),
        _ => None,
    };
    let id = match (mapped, revision_id(value)) {
        (Some(id), Some(Any::String(revision))) => {
            if let Some(save_ids) = save_ids {
                save_ids.explicit.insert(id as u32, revision.to_string());
            }
            id
        }
        (Some(id), _) => id,
        (None, Some(Any::Number(id))) if id.is_finite() => *id,
        (None, Some(Any::BigInt(id))) => *id as f64,
        (None, Some(Any::String(id))) => parse_js_number(id).unwrap_or_else(|| {
            let (placeholder, number) = if let Some(save_ids) = save_ids {
                save_ids.placeholder(id)
            } else {
                let placeholder = fnv53(id);
                (placeholder, placeholder as f64)
            };
            placeholders.insert(placeholder);
            number
        }),
        _ => 0.0,
    };
    Some(TrackedChangeInfo {
        id,
        author: text("author").unwrap_or_else(|| "Unknown".to_owned()),
        date: text("date"),
    })
}

/// The finite number JavaScript's `Number(text)` reads, if any.
fn parse_js_number(text: &str) -> Option<f64> {
    let text = text.trim_matches(js_space);
    if text.is_empty() {
        return Some(0.0);
    }
    for (prefix, radix) in [("0x", 16_u32), ("0o", 8), ("0b", 2)] {
        if text
            .get(..2)
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
        {
            return parse_radix_number(&text[2..], radix);
        }
    }
    if !text
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'+' | b'-' | b'.' | b'e' | b'E'))
    {
        return None;
    }
    text.parse::<f64>().ok().filter(|value| value.is_finite())
}

fn parse_radix_number(digits: &str, radix: u32) -> Option<f64> {
    if digits.is_empty() {
        return None;
    }
    let mut leading = 0_u64;
    let mut shift = 0;
    let mut sticky = false;
    let width = radix.trailing_zeros();
    for digit in digits.chars() {
        let digit = u64::from(digit.to_digit(radix)?);
        if leading < 1 << 54 {
            leading = (leading << width) | digit;
        } else {
            shift += width;
            sticky |= digit != 0;
            if shift > 1023 {
                return None;
            }
        }
    }
    let dropped = (u64::BITS - leading.leading_zeros()).saturating_sub(53);
    if dropped == 0 {
        return Some(leading as f64);
    }
    let half = 1 << (dropped - 1);
    let tail = leading & ((half << 1) - 1);
    let high = leading >> dropped;
    let rounded = high + u64::from(tail > half || (tail == half && (sticky || high & 1 != 0)));
    let number = rounded as f64 * 2.0_f64.powi((shift + dropped) as i32);
    number.is_finite().then_some(number)
}

fn fnv53(text: &str) -> u64 {
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    hash & ((1 << 53) - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_revision_ids_as_javascript_numbers() {
        for (text, number) in [
            ("12", Some(12.0)),
            (" 7 ", Some(7.0)),
            ("\u{feff}7\u{2029}", Some(7.0)),
            ("\u{0085}7", None),
            ("", Some(0.0)),
            ("0x1A", Some(26.0)),
            (
                "0x1000000000000081",
                Some(f64::from_bits(0x43b0_0000_0000_0001)),
            ),
            ("1e3", Some(1000.0)),
            ("41:2", None),
            ("Infinity", None),
            ("-0x1", None),
            ("é", None),
        ] {
            assert_eq!(parse_js_number(text), number, "{text}");
        }
    }

    #[test]
    fn repro_m9_nel_prefixed_revision_id_is_a_session_id() {
        let revision_id = "\u{0085}7";
        let stamp = Any::from(std::collections::HashMap::from([(
            "revisionId".to_owned(),
            Any::from(revision_id),
        )]));
        let mut placeholders = BTreeSet::new();
        let info = tracked_info(Some(&stamp), None, &mut placeholders, None).unwrap();
        let expected = fnv53(revision_id);

        assert_eq!(
            (info.id, placeholders),
            (expected as f64, BTreeSet::from([expected]))
        );
    }
}
