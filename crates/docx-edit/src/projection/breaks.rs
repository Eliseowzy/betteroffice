use docx_parse::inline::{InlineNode, RawInlineXml, RawInlineXmlType, Run, RunContent, RunType};
use docx_parse::paragraph::{Paragraph, ParagraphContent};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::boundaries::{
    Boundary, BoundaryKind, insert_boundaries, paragraph_content_length, run_content_length,
    split_utf16,
};
use super::paragraph;
use super::runs::{self, OriginalBoundary};
use super::story::PlacedSegment;
use crate::SegmentContent;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum BlockBreakKind {
    Page,
    Column,
}

impl BlockBreakKind {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Page => "page",
            Self::Column => "column",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RecordedBreak {
    pub(super) offset: usize,
    #[serde(rename = "type")]
    pub(super) break_type: BlockBreakKind,
}

pub(super) struct LiveParagraphBreaks<'a> {
    pub(super) leading: &'a [BlockBreakKind],
    pub(super) trailing: &'a [BlockBreakKind],
    pub(super) leading_page: bool,
}

pub(super) fn block_break_kind(embed_kind: &str) -> Option<BlockBreakKind> {
    match embed_kind {
        "pageBreak" => Some(BlockBreakKind::Page),
        "columnBreak" => Some(BlockBreakKind::Column),
        _ => None,
    }
}

pub(super) fn is_block_break_segment(segment: &SegmentContent) -> bool {
    matches!(segment, SegmentContent::OtherEmbed { kind, .. } if block_break_kind(kind).is_some())
}

pub(super) fn break_run(kind: BlockBreakKind) -> ParagraphContent {
    ParagraphContent::Inline(InlineNode::Run(Run {
        node_type: RunType::Run,
        formatting: None,
        property_changes: None,
        content: vec![RunContent::Break {
            break_type: Some(kind.as_str().to_owned()),
            clear: None,
        }],
        direction_scopes: Vec::new(),
    }))
}

pub(super) fn page_break_paragraph() -> Paragraph {
    paragraph::new(None, None, None, vec![break_run(BlockBreakKind::Page)])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FlowToken {
    Break(BlockBreakKind),
    Visible,
}

fn run_flow_tokens(run: &Run, tokens: &mut Vec<FlowToken>) {
    for content in &run.content {
        match content {
            RunContent::Break {
                break_type: Some(kind),
                ..
            } if kind == "page" => tokens.push(FlowToken::Break(BlockBreakKind::Page)),
            RunContent::Break {
                break_type: Some(kind),
                ..
            } if kind == "column" => tokens.push(FlowToken::Break(BlockBreakKind::Column)),
            RunContent::Text { text, .. } if text.is_empty() => {}
            _ => tokens.push(FlowToken::Visible),
        }
    }
}

fn inline_flow_tokens(node: &InlineNode, tokens: &mut Vec<FlowToken>) {
    match node {
        InlineNode::Run(run) => run_flow_tokens(run, tokens),
        InlineNode::Hyperlink(link) => {
            for child in &link.children {
                if let InlineNode::Run(run) = child {
                    run_flow_tokens(run, tokens);
                }
            }
        }
        InlineNode::SimpleField(field) => {
            for run in &field.content {
                run_flow_tokens(run, tokens);
            }
        }
        InlineNode::ComplexField(field) => {
            for child in field.field_code.iter().chain(&field.field_result) {
                run_flow_tokens(child, tokens);
            }
        }
        InlineNode::InlineSdt(sdt) => {
            for child in &sdt.content {
                inline_flow_tokens(child, tokens);
            }
        }
        InlineNode::Tracked(tracked) => {
            for child in &tracked.content {
                if let InlineNode::Run(run) = child {
                    run_flow_tokens(run, tokens);
                }
            }
        }
        InlineNode::Math(_) => tokens.push(FlowToken::Visible),
        _ => {}
    }
}

fn flow_tokens(content: &[ParagraphContent]) -> Vec<FlowToken> {
    let mut tokens = Vec::new();
    for item in content {
        match item {
            ParagraphContent::Inline(node) => inline_flow_tokens(node, &mut tokens),
            ParagraphContent::Tracked(tracked) => {
                for child in &tracked.content {
                    if let InlineNode::Run(run) = child {
                        run_flow_tokens(run, &mut tokens);
                    }
                }
            }
            _ => {}
        }
    }
    tokens
}

pub(super) fn leading_block_breaks(paragraph: &Paragraph) -> Vec<BlockBreakKind> {
    let tokens = flow_tokens(&paragraph.content);
    if !tokens.contains(&FlowToken::Visible) {
        let Some(last_col) = tokens
            .iter()
            .rposition(|token| *token == FlowToken::Break(BlockBreakKind::Column))
        else {
            return Vec::new();
        };
        return tokens[..=last_col]
            .iter()
            .filter_map(|token| match token {
                FlowToken::Break(kind) => Some(*kind),
                FlowToken::Visible => None,
            })
            .collect();
    }
    if tokens.first() == Some(&FlowToken::Break(BlockBreakKind::Column)) {
        vec![BlockBreakKind::Column]
    } else {
        Vec::new()
    }
}

pub(super) fn trailing_block_breaks(content: &[ParagraphContent]) -> Vec<BlockBreakKind> {
    let tokens = flow_tokens(content);
    if !tokens.contains(&FlowToken::Visible) {
        let start = tokens
            .iter()
            .rposition(|token| *token == FlowToken::Break(BlockBreakKind::Column))
            .map_or(0, |index| index + 1);
        return tokens[start..]
            .iter()
            .filter_map(|token| match token {
                FlowToken::Break(kind) => Some(*kind),
                FlowToken::Visible => None,
            })
            .collect();
    }
    let mut trailing = Vec::new();
    let mut leading = false;
    let mut visible = false;
    for token in tokens {
        match token {
            FlowToken::Visible => visible = true,
            FlowToken::Break(kind) => {
                if visible || leading {
                    trailing.push(kind);
                } else {
                    leading = true;
                }
            }
        }
    }
    trailing
}

pub(super) fn boundary_content(
    boundary: &OriginalBoundary,
    formatting: &Map<String, Value>,
) -> Vec<RunContent> {
    let Some(breaks) = boundary
        .breaks
        .as_deref()
        .filter(|breaks| !breaks.is_empty())
    else {
        return runs::run_content(&boundary.text, formatting);
    };
    let mut content = Vec::new();
    let mut remaining = boundary.text.as_str();
    let mut cursor = 0usize;
    let total = boundary.text.encode_utf16().count();
    for entry in breaks {
        let at = entry.offset.clamp(cursor, total);
        if at > cursor {
            let (chunk, rest) = split_utf16(remaining, at - cursor);
            content.extend(runs::run_content(chunk, formatting));
            remaining = rest;
        }
        content.push(RunContent::Break {
            break_type: Some(entry.break_type.as_str().to_owned()),
            clear: None,
        });
        cursor = at;
    }
    if !remaining.is_empty() {
        content.extend(runs::run_content(remaining, formatting));
    }
    content
}

fn boundary_source(boundary: &OriginalBoundary) -> ParagraphContent {
    if boundary.formats_run == Some(false) {
        ParagraphContent::Inline(InlineNode::RawXml(Box::new(RawInlineXml {
            node_type: RawInlineXmlType::RawXml,
            xml: String::new(),
            source_ordinal: None,
        })))
    } else {
        ParagraphContent::Inline(InlineNode::Run(Run {
            node_type: RunType::Run,
            formatting: None,
            property_changes: None,
            content: boundary_content(boundary, &Map::new()),
            direction_scopes: Vec::new(),
        }))
    }
}

pub(super) fn live_run_boundaries(
    boundaries: &[OriginalBoundary],
    live: &LiveParagraphBreaks<'_>,
) -> Vec<OriginalBoundary> {
    let has_note_marks = |boundary: &OriginalBoundary| {
        boundary
            .note_marks
            .as_ref()
            .is_some_and(|marks| !marks.is_empty())
    };
    let count: usize = boundaries
        .iter()
        .map(|boundary| {
            if has_note_marks(boundary) {
                0
            } else {
                boundary.breaks.as_ref().map_or(0, Vec::len)
            }
        })
        .sum();
    if count == 0 {
        return boundaries.to_vec();
    }
    let source: Vec<_> = boundaries.iter().map(boundary_source).collect();
    let hoisted = count.saturating_sub(trailing_block_breaks(&source).len());
    let visible = flow_tokens(&source).contains(&FlowToken::Visible);
    let mut index = 0usize;
    let mut leading = 0usize;
    let mut trailing = 0usize;
    boundaries
        .iter()
        .map(|boundary| {
            let Some(entries) = boundary.breaks.as_ref().filter(|b| !b.is_empty()) else {
                return boundary.clone();
            };
            if has_note_marks(boundary) {
                return boundary.clone();
            }
            let breaks: Vec<_> = entries
                .iter()
                .filter(|entry| {
                    let before = index < hoisted;
                    index += 1;
                    if before && visible && entry.break_type == BlockBreakKind::Page {
                        return live.leading_page;
                    }
                    if before {
                        if live.leading.get(leading) != Some(&entry.break_type) {
                            return false;
                        }
                        leading += 1;
                    } else {
                        if live.trailing.get(trailing) != Some(&entry.break_type) {
                            return false;
                        }
                        trailing += 1;
                    }
                    true
                })
                .cloned()
                .collect();
            if breaks.len() == entries.len() {
                boundary.clone()
            } else {
                OriginalBoundary {
                    breaks: Some(breaks),
                    ..boundary.clone()
                }
            }
        })
        .collect()
}

pub(super) fn paragraph_breaks_are_live(
    content: &[ParagraphContent],
    live: &LiveParagraphBreaks<'_>,
) -> bool {
    let tokens = flow_tokens(content);
    let leading_page_ok = !(tokens.first() == Some(&FlowToken::Break(BlockBreakKind::Page))
        && tokens.contains(&FlowToken::Visible))
        || live.leading_page;
    let dummy = paragraph::new(None, None, None, content.to_vec());
    let leading_ok = leading_block_breaks(&dummy)
        .iter()
        .enumerate()
        .all(|(i, kind)| live.leading.get(i) == Some(kind));
    let trailing_ok = trailing_block_breaks(content)
        .iter()
        .enumerate()
        .all(|(i, kind)| live.trailing.get(i) == Some(kind));
    leading_page_ok && leading_ok && trailing_ok
}

pub(super) fn with_live_leading_page(
    mut content: Vec<ParagraphContent>,
    live: &LiveParagraphBreaks<'_>,
) -> Vec<ParagraphContent> {
    if live.leading_page
        && flow_tokens(&content).first() != Some(&FlowToken::Break(BlockBreakKind::Page))
    {
        content.insert(0, break_run(BlockBreakKind::Page));
    }
    content
}

pub(super) fn holds_kept_word_inline(content: &[ParagraphContent]) -> bool {
    fn check_inline(node: &InlineNode) -> bool {
        match node {
            InlineNode::RawXml(raw) => {
                let trimmed = raw.xml.trim_start();
                trimmed.starts_with("<w:") && !trimmed.trim_end().ends_with("/>")
            }
            InlineNode::Hyperlink(link) => link.children.iter().any(check_inline),
            _ => false,
        }
    }
    content.iter().any(|child| match child {
        ParagraphContent::Inline(node) => check_inline(node),
        _ => false,
    })
}

fn plain_runs_text(children: &[InlineNode]) -> Option<String> {
    let mut text = String::new();
    for child in children {
        let InlineNode::Run(run) = child else {
            return None;
        };
        for entry in &run.content {
            let RunContent::Text { text: t, .. } = entry else {
                return None;
            };
            text.push_str(t);
        }
    }
    Some(text)
}

fn inline_span_text(child: &ParagraphContent) -> Option<String> {
    match child {
        ParagraphContent::Inline(InlineNode::SimpleField(_))
        | ParagraphContent::Inline(InlineNode::InlineSdt(_))
        | ParagraphContent::Inline(InlineNode::Math(_)) => Some("\u{fffc}".to_owned()),
        ParagraphContent::Inline(InlineNode::ComplexField(field)) => {
            let has_nested = [&field.structured_code, &field.structured_result]
                .into_iter()
                .flatten()
                .flat_map(|section| section.inline.iter().flatten())
                .any(|node| matches!(node, InlineNode::Hyperlink(_) | InlineNode::SimpleField(_)));
            (!has_nested).then(|| "\u{fffc}".to_owned())
        }
        ParagraphContent::Inline(InlineNode::Hyperlink(link)) => plain_runs_text(
            link.structured_children
                .as_deref()
                .unwrap_or(&link.children),
        ),
        ParagraphContent::Tracked(tracked) => plain_runs_text(&tracked.content),
        _ => None,
    }
}

pub(super) fn source_break_boundaries(source: Option<&Paragraph>) -> Vec<OriginalBoundary> {
    let Some(source) = source else {
        return Vec::new();
    };
    let mut boundaries = Vec::new();
    for child in &source.content {
        match child {
            ParagraphContent::Inline(InlineNode::Run(run)) => {
                let mut text = String::new();
                let mut breaks = Vec::new();
                for entry in &run.content {
                    match entry {
                        RunContent::Text { text: t, .. } => text.push_str(t),
                        RunContent::CommentReference { .. } => text.push('\u{fffc}'),
                        RunContent::Break {
                            break_type: Some(kind),
                            ..
                        } if kind == "page" => breaks.push(RecordedBreak {
                            offset: text.encode_utf16().count(),
                            break_type: BlockBreakKind::Page,
                        }),
                        RunContent::Break {
                            break_type: Some(kind),
                            ..
                        } if kind == "column" => breaks.push(RecordedBreak {
                            offset: text.encode_utf16().count(),
                            break_type: BlockBreakKind::Column,
                        }),
                        _ => return Vec::new(),
                    }
                }
                boundaries.push(OriginalBoundary {
                    text,
                    marks_key: None,
                    formatting: None,
                    breaks: Some(breaks),
                    note_marks: None,
                    property_changes: None,
                    inline: None,
                    formats_run: None,
                });
            }
            ParagraphContent::Inline(InlineNode::RawXml(raw)) => {
                let trimmed = raw.xml.trim_start();
                if trimmed.starts_with("<w:") && !trimmed.trim_end().ends_with("/>") {
                    boundaries.push(OriginalBoundary {
                        text: "\u{fffc}".to_owned(),
                        marks_key: None,
                        formatting: None,
                        breaks: None,
                        note_marks: None,
                        property_changes: None,
                        inline: None,
                        formats_run: Some(false),
                    });
                }
            }
            ParagraphContent::Inline(InlineNode::BookmarkStart(_) | InlineNode::BookmarkEnd(_))
            | ParagraphContent::CommentRange(_)
            | ParagraphContent::RangeStart(_)
            | ParagraphContent::RangeEnd(_) => {}
            _ => {
                let Some(span) = inline_span_text(child) else {
                    return Vec::new();
                };
                boundaries.push(OriginalBoundary {
                    text: span,
                    marks_key: None,
                    formatting: None,
                    breaks: None,
                    note_marks: None,
                    property_changes: None,
                    inline: Some(true),
                    formats_run: None,
                });
            }
        }
    }
    boundaries
}

#[derive(Clone, Copy)]
struct TextAlignment {
    prefix: usize,
    suffix: usize,
}

fn text_alignment(recorded: &[u16], live: &[u16], prefix_first: bool) -> TextAlignment {
    let shared = recorded.len().min(live.len());
    let mut prefix = 0usize;
    let mut suffix = 0usize;
    if prefix_first {
        while prefix < shared && recorded[prefix] == live[prefix] {
            prefix += 1;
        }
        while suffix < shared - prefix
            && recorded[recorded.len() - 1 - suffix] == live[live.len() - 1 - suffix]
        {
            suffix += 1;
        }
    } else {
        while suffix < shared
            && recorded[recorded.len() - 1 - suffix] == live[live.len() - 1 - suffix]
        {
            suffix += 1;
        }
        while prefix < shared - suffix && recorded[prefix] == live[prefix] {
            prefix += 1;
        }
    }
    TextAlignment { prefix, suffix }
}

fn map_recorded_offset(
    offset: usize,
    recorded_len: usize,
    live_len: usize,
    alignment: TextAlignment,
) -> usize {
    if offset <= alignment.prefix {
        offset
    } else if offset >= recorded_len - alignment.suffix {
        offset + live_len - recorded_len
    } else {
        offset.min(live_len.saturating_sub(alignment.suffix))
    }
}

fn at_child_boundaries(content: &[ParagraphContent], offsets: &[usize]) -> bool {
    let mut index = 0usize;
    let mut start = 0usize;
    for child in content {
        let end = start + paragraph_content_length(child);
        while index < offsets.len() && offsets[index] <= start {
            index += 1;
        }
        if index < offsets.len() && offsets[index] < end {
            let ParagraphContent::Inline(InlineNode::Run(run)) = child else {
                return false;
            };
            let mut at = start;
            for entry in &run.content {
                let next = at + run_content_length(entry);
                while index < offsets.len() && offsets[index] <= at {
                    index += 1;
                }
                if !matches!(entry, RunContent::Text { .. })
                    && index < offsets.len()
                    && offsets[index] < next
                {
                    return false;
                }
                at = next;
            }
        }
        start = end;
    }
    true
}

fn break_places_are_certain(
    offsets: &[usize],
    recorded: &[u16],
    live: &[u16],
    content: &[ParagraphContent],
    first: TextAlignment,
    length: usize,
) -> bool {
    if length != live.len() {
        return false;
    }
    let last = text_alignment(recorded, live, false);
    let inside = |offset: usize, align: TextAlignment| {
        align.prefix < offset && offset < recorded.len().saturating_sub(align.suffix)
    };
    let mut mapped = Vec::with_capacity(offsets.len());
    for &offset in offsets {
        if inside(offset, first) || inside(offset, last) {
            return false;
        }
        let place = map_recorded_offset(offset, recorded.len(), live.len(), first);
        if place != map_recorded_offset(offset, recorded.len(), live.len(), last) {
            return false;
        }
        mapped.push(place);
    }
    mapped.sort_unstable();
    at_child_boundaries(content, &mapped)
}

pub(super) fn restore_recorded_breaks(
    content: Vec<ParagraphContent>,
    items: &[PlacedSegment],
    boundaries: &[OriginalBoundary],
    live_breaks: &LiveParagraphBreaks<'_>,
) -> Vec<ParagraphContent> {
    let mut breaks = Vec::new();
    let mut start = 0usize;
    for boundary in boundaries {
        let has_note_marks = boundary
            .note_marks
            .as_ref()
            .is_some_and(|marks| !marks.is_empty());
        let len = boundary.text.encode_utf16().count();
        let mut cursor = 0usize;
        if !has_note_marks {
            for entry in boundary.breaks.iter().flatten() {
                cursor = entry.offset.clamp(cursor, len);
                breaks.push((start + cursor, entry.break_type));
            }
        }
        start += len;
    }
    if breaks.is_empty() {
        return content;
    }
    let source: Vec<_> = boundaries.iter().map(boundary_source).collect();
    let trailing = trailing_block_breaks(&source);
    let hoisted = breaks.len().saturating_sub(trailing.len());
    let visible = flow_tokens(&source).contains(&FlowToken::Visible);
    let kept: Vec<_> = breaks
        .into_iter()
        .enumerate()
        .filter(|(index, (offset, kind))| {
            *index >= hoisted || (visible && *kind == BlockBreakKind::Page) || *offset > 0
        })
        .map(|(_, entry)| entry)
        .collect();
    let recorded: Vec<u16> = boundaries
        .iter()
        .flat_map(|boundary| boundary.text.encode_utf16())
        .collect();
    let mut live = Vec::new();
    for item in items {
        match &item.segment.content {
            SegmentContent::Text(text) => live.extend(text.encode_utf16()),
            content if is_block_break_segment(content) => {}
            _ => live.push(0xfffc),
        }
    }
    let alignment = text_alignment(&recorded, &live, true);
    let length: usize = content.iter().map(paragraph_content_length).sum();
    if boundaries
        .iter()
        .any(|boundary| boundary.inline == Some(true))
    {
        let offsets: Vec<usize> = kept.iter().map(|(offset, _)| *offset).collect();
        if !break_places_are_certain(&offsets, &recorded, &live, &content, alignment, length) {
            return content;
        }
    }
    let boundary_list: Vec<Boundary<BlockBreakKind>> = kept
        .iter()
        .enumerate()
        .map(|(id, &(offset, kind))| {
            let mapped = map_recorded_offset(offset, recorded.len(), live.len(), alignment);
            Boundary {
                id: id as f64,
                kind: BoundaryKind::Start,
                offset: mapped.min(length),
                data: kind,
            }
        })
        .collect();
    let placed = insert_boundaries(content.clone(), boundary_list, |boundary| {
        break_run(boundary.data)
    });
    let placed_trailing = trailing_block_breaks(&placed);
    if placed_trailing == trailing && paragraph_breaks_are_live(&placed, live_breaks) {
        placed
    } else {
        content
    }
}
