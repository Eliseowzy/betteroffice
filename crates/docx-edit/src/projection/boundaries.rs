use std::cmp::Ordering;
use std::collections::HashSet;

use docx_parse::inline::{Hyperlink, InlineNode, Run, RunContent};
use docx_parse::paragraph::{ParagraphContent, TrackedInline};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BoundaryKind {
    Start,
    End,
}

#[derive(Clone, Debug)]
pub(super) struct Boundary<T> {
    pub(super) id: f64,
    pub(super) kind: BoundaryKind,
    pub(super) offset: usize,
    pub(super) data: T,
}

pub(super) fn run_content_length(content: &RunContent) -> usize {
    match content {
        RunContent::Text { text, .. } | RunContent::InstrText { text } => {
            text.encode_utf16().count()
        }
        RunContent::Symbol { char, .. } => char.encode_utf16().count(),
        RunContent::Tab
        | RunContent::SoftHyphen
        | RunContent::NoBreakHyphen
        | RunContent::FootnoteRef { .. }
        | RunContent::EndnoteRef { .. }
        | RunContent::HorizontalRule { .. }
        | RunContent::CommentReference { .. }
        | RunContent::Drawing { .. }
        | RunContent::Shape { .. }
        | RunContent::Chart { .. }
        | RunContent::OpaqueDrawing { .. } => 1,
        RunContent::Break { break_type, .. }
            if matches!(break_type.as_deref(), None | Some("textWrapping")) =>
        {
            1
        }
        _ => 0,
    }
}

pub(super) fn run_text_length(run: &Run) -> usize {
    run.content.iter().map(run_content_length).sum()
}

fn link_child_length(child: &InlineNode) -> usize {
    match child {
        InlineNode::Run(run) => run_text_length(run),
        InlineNode::SimpleField(_)
        | InlineNode::ComplexField(_)
        | InlineNode::InlineSdt(_)
        | InlineNode::Math(_) => 1,
        _ => 0,
    }
}

pub(super) fn inline_node_length(node: &InlineNode) -> usize {
    match node {
        InlineNode::Run(run) => run_text_length(run),
        InlineNode::Hyperlink(link) => link
            .structured_children
            .as_deref()
            .unwrap_or(&link.children)
            .iter()
            .map(link_child_length)
            .sum(),
        InlineNode::ComplexField(field) => {
            let nested: usize = [&field.structured_code, &field.structured_result]
                .into_iter()
                .flatten()
                .flat_map(|section| section.inline.iter().flatten())
                .filter(|child| {
                    matches!(child, InlineNode::Hyperlink(_) | InlineNode::SimpleField(_))
                })
                .map(inline_node_length)
                .sum();
            1 + nested
        }
        InlineNode::SimpleField(_) | InlineNode::InlineSdt(_) | InlineNode::Math(_) => 1,
        InlineNode::Tracked(tracked) => tracked.content.iter().map(inline_node_length).sum(),
        InlineNode::RawXml(raw)
            if raw.xml.trim_start().starts_with("<w:") && !raw.xml.trim_end().ends_with("/>") =>
        {
            1
        }
        _ => 0,
    }
}

pub(super) fn paragraph_content_length(content: &ParagraphContent) -> usize {
    match content {
        ParagraphContent::Inline(node) => inline_node_length(node),
        ParagraphContent::Tracked(tracked) => tracked.content.iter().map(inline_node_length).sum(),
        ParagraphContent::RangeStart(_)
        | ParagraphContent::RangeEnd(_)
        | ParagraphContent::CommentRange(_) => 0,
    }
}

pub(super) fn split_utf16(text: &str, at: usize) -> (&str, &str) {
    if at == 0 {
        return ("", text);
    }
    let mut units = 0;
    for (byte_index, ch) in text.char_indices() {
        let next = units + ch.len_utf16();
        if next >= at {
            let split = if next == at {
                byte_index + ch.len_utf8()
            } else {
                byte_index
            };
            return text.split_at(split);
        }
        units = next;
    }
    (text, "")
}

fn split_items<T>(
    items: Vec<T>,
    at: usize,
    length: impl Fn(&T) -> usize,
    split: impl Fn(T, usize) -> Option<(Option<T>, Option<T>)>,
) -> Option<(Vec<T>, Vec<T>)> {
    let mut left = Vec::new();
    let mut right = Vec::new();
    let mut offset = 0;
    for item in items {
        let width = length(&item);
        if offset >= at {
            right.push(item);
        } else if offset + width <= at {
            left.push(item);
        } else {
            let (first, second) = split(item, at - offset)?;
            if let Some(first) = first {
                left.push(first);
            }
            if let Some(second) = second {
                right.push(second);
            }
        }
        offset += width;
    }
    Some((left, right))
}

fn split_run_content(
    content: RunContent,
    at: usize,
) -> Option<(Option<RunContent>, Option<RunContent>)> {
    match content {
        RunContent::Text {
            text,
            preserve_space,
        } => {
            let (left, right) = split_utf16(&text, at);
            Some((
                Some(RunContent::Text {
                    text: left.to_owned(),
                    preserve_space,
                }),
                Some(RunContent::Text {
                    text: right.to_owned(),
                    preserve_space,
                }),
            ))
        }
        RunContent::InstrText { text } => {
            let (left, right) = split_utf16(&text, at);
            Some((
                Some(RunContent::InstrText {
                    text: left.to_owned(),
                }),
                Some(RunContent::InstrText {
                    text: right.to_owned(),
                }),
            ))
        }
        _ => None,
    }
}

fn split_run(run: Run, at: usize) -> Option<(Option<Run>, Option<Run>)> {
    let (left, right) = split_items(
        run.content.clone(),
        at,
        run_content_length,
        split_run_content,
    )?;
    let make = |content: Vec<RunContent>| {
        (!content.is_empty()).then(|| Run {
            content,
            ..run.clone()
        })
    };
    Some((make(left), make(right)))
}

fn link_part(link: &Hyperlink, children: Vec<InlineNode>) -> Option<Hyperlink> {
    if children.is_empty() {
        return None;
    }
    let legacy: Vec<InlineNode> = children
        .iter()
        .filter(|child| {
            matches!(
                child,
                InlineNode::Run(_) | InlineNode::BookmarkStart(_) | InlineNode::BookmarkEnd(_)
            )
        })
        .cloned()
        .collect();
    let structured_children = link.structured_children.is_some().then_some(children);
    Some(Hyperlink {
        children: legacy,
        structured_children,
        ..link.clone()
    })
}

fn split_inline_node(
    node: InlineNode,
    at: usize,
) -> Option<(Option<InlineNode>, Option<InlineNode>)> {
    match node {
        InlineNode::Run(run) => {
            let (left, right) = split_run(run, at)?;
            Some((left.map(InlineNode::Run), right.map(InlineNode::Run)))
        }
        InlineNode::Hyperlink(link) => {
            let children = link
                .structured_children
                .clone()
                .unwrap_or_else(|| link.children.clone());
            let (left, right) = split_items(children, at, link_child_length, |child, offset| {
                if let InlineNode::Run(run) = child {
                    let (l, r) = split_run(run, offset)?;
                    Some((l.map(InlineNode::Run), r.map(InlineNode::Run)))
                } else {
                    None
                }
            })?;
            Some((
                link_part(&link, left).map(|l| InlineNode::Hyperlink(Box::new(l))),
                link_part(&link, right).map(|r| InlineNode::Hyperlink(Box::new(r))),
            ))
        }
        InlineNode::Tracked(tracked) => {
            let (left, right) = split_items(
                tracked.content.clone(),
                at,
                inline_node_length,
                split_inline_node,
            )?;
            let make = |content: Vec<InlineNode>| {
                (!content.is_empty()).then(|| {
                    InlineNode::Tracked(Box::new(TrackedInline {
                        content,
                        ..(*tracked).clone()
                    }))
                })
            };
            Some((make(left), make(right)))
        }
        _ => None,
    }
}

fn split_content(
    content: &ParagraphContent,
    at: usize,
) -> Option<(Option<ParagraphContent>, Option<ParagraphContent>)> {
    match content {
        ParagraphContent::Inline(node) => {
            let (left, right) = split_inline_node(node.clone(), at)?;
            Some((
                left.map(ParagraphContent::Inline),
                right.map(ParagraphContent::Inline),
            ))
        }
        ParagraphContent::Tracked(tracked) => {
            let (left, right) = split_items(
                tracked.content.clone(),
                at,
                inline_node_length,
                split_inline_node,
            )?;
            let make = |content: Vec<InlineNode>| {
                (!content.is_empty()).then(|| {
                    ParagraphContent::Tracked(TrackedInline {
                        content,
                        ..tracked.clone()
                    })
                })
            };
            Some((make(left), make(right)))
        }
        _ => None,
    }
}

pub(super) fn insert_boundaries<T>(
    content: Vec<ParagraphContent>,
    mut boundaries: Vec<Boundary<T>>,
    make_marker: impl Fn(&Boundary<T>) -> ParagraphContent,
) -> Vec<ParagraphContent> {
    if boundaries.is_empty() {
        return content;
    }
    let starts: HashSet<(usize, u64)> = boundaries
        .iter()
        .filter(|b| b.kind == BoundaryKind::Start)
        .map(|b| (b.offset, b.id.to_bits()))
        .collect();
    let carets: HashSet<(usize, u64)> = boundaries
        .iter()
        .filter(|b| b.kind == BoundaryKind::End && starts.contains(&(b.offset, b.id.to_bits())))
        .map(|b| (b.offset, b.id.to_bits()))
        .collect();
    let rank = |b: &Boundary<T>| -> u8 {
        if carets.contains(&(b.offset, b.id.to_bits())) {
            1
        } else if b.kind == BoundaryKind::End {
            0
        } else {
            2
        }
    };
    boundaries.sort_by(|left, right| {
        left.offset
            .cmp(&right.offset)
            .then_with(|| rank(left).cmp(&rank(right)))
            .then_with(|| left.id.partial_cmp(&right.id).unwrap_or(Ordering::Equal))
            .then_with(|| match (left.kind, right.kind) {
                (BoundaryKind::Start, BoundaryKind::End) => Ordering::Less,
                (BoundaryKind::End, BoundaryKind::Start) => Ordering::Greater,
                _ => Ordering::Equal,
            })
    });

    let mut result = Vec::with_capacity(content.len() + boundaries.len());
    let mut cursor = 0usize;
    let mut boundary_index = 0usize;
    let emit = |offset: usize, boundary_index: &mut usize, result: &mut Vec<ParagraphContent>| {
        while *boundary_index < boundaries.len() && boundaries[*boundary_index].offset <= offset {
            result.push(make_marker(&boundaries[*boundary_index]));
            *boundary_index += 1;
        }
    };

    emit(0, &mut boundary_index, &mut result);
    for child in content {
        let end = cursor + paragraph_content_length(&child);
        let mut item = Some(child);
        while let Some(current) = item.as_ref() {
            if boundary_index >= boundaries.len() || boundaries[boundary_index].offset >= end {
                break;
            }
            let offset = boundaries[boundary_index].offset;
            let Some((left, right)) = split_content(current, offset - cursor) else {
                break;
            };
            if let Some(left) = left {
                result.push(left);
            }
            cursor = offset;
            emit(cursor, &mut boundary_index, &mut result);
            item = right;
        }
        let inside_start = boundary_index;
        while boundary_index < boundaries.len() && boundaries[boundary_index].offset < end {
            boundary_index += 1;
        }
        let inside = &boundaries[inside_start..boundary_index];
        for boundary in inside {
            if boundary.kind == BoundaryKind::Start {
                result.push(make_marker(boundary));
            }
        }
        if let Some(item) = item {
            result.push(item);
        }
        for boundary in inside {
            if boundary.kind == BoundaryKind::End {
                result.push(make_marker(boundary));
            }
        }
        cursor = end;
        emit(cursor, &mut boundary_index, &mut result);
    }
    emit(usize::MAX, &mut boundary_index, &mut result);
    result
}
