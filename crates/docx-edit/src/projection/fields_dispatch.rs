use std::borrow::Cow;
use std::sync::Arc;

use docx_parse::BlockContent;
use docx_parse::inline::{Hyperlink, HyperlinkType, InlineNode};
use docx_parse::paragraph::Paragraph;
use yrs::Any;

use super::{
    Attrs, Lowered, LoweringInput, ProjectionContext, ProjectionError, ProjectionFamily,
    ProjectionHooks, StoryPosition, StoryProjection, runs::AuthoredRuns, story::opaque_type,
};
use super::{breaks, drawings, fields, runs, sdt};
use crate::{ParagraphProperties, SegmentContent, StorySegment};

pub(super) struct Hooks;
pub(super) type StoryData = ();

pub(super) const MARKS: &[&str] = &["fieldResult", "hyperlink"];

pub(super) fn defer_boundary_content(
    story: &mut StoryPosition<'_>,
    _attrs: &Attrs,
    authored: &AuthoredRuns<'_>,
) {
    let paragraph = Some(story.state.paragraph_index);
    if authored.has_note_marks() {
        story
            .result
            .defer(ProjectionFamily::Fields, "noteMarks", story.id, paragraph);
    }
}

pub(super) fn hyperlink_key(attrs: &Attrs) -> Option<String> {
    let Any::Map(link) = attrs.get("hyperlink")? else {
        return None;
    };
    let href = match link.get("href") {
        Some(Any::String(href)) => href.as_ref(),
        _ => "",
    };
    Some(href.to_owned())
}

pub(super) fn hyperlink_history(attrs: &Attrs) -> Option<bool> {
    let Any::Map(link) = attrs.get("hyperlink")? else {
        return None;
    };
    match link.get("history") {
        Some(Any::Bool(value)) => Some(*value),
        _ => None,
    }
}

pub(super) fn current_hyperlink_key(link: &Hyperlink) -> Cow<'_, str> {
    if let Some(href) = link.href.as_deref().filter(|href| !href.is_empty()) {
        return Cow::Borrowed(href);
    }
    if let Some(anchor) = link.anchor.as_deref().filter(|anchor| !anchor.is_empty()) {
        return Cow::Owned(format!("#{anchor}"));
    }
    Cow::Borrowed("")
}

pub(super) fn create_hyperlink(attrs: &Attrs) -> Option<Hyperlink> {
    let Any::Map(link) = attrs.get("hyperlink")? else {
        return None;
    };
    let non_empty = |key: &str| match link.get(key) {
        Some(Any::String(value)) if !value.is_empty() => Some(value.to_string()),
        _ => None,
    };
    let href = match link.get("href") {
        Some(Any::String(value)) => value.as_ref(),
        _ => "",
    };
    let tooltip = non_empty("tooltip");
    let history = match link.get("history") {
        Some(Any::Bool(value)) => Some(*value),
        _ => None,
    };
    if let Some(anchor) = href.strip_prefix('#') {
        Some(Hyperlink {
            node_type: HyperlinkType::Hyperlink,
            relationship_id: None,
            href: None,
            anchor: Some(anchor.to_owned()),
            tooltip,
            target: None,
            history,
            doc_location: None,
            children: Vec::new(),
            structured_children: None,
        })
    } else {
        Some(Hyperlink {
            node_type: HyperlinkType::Hyperlink,
            relationship_id: non_empty("rId"),
            href: Some(href.to_owned()),
            anchor: None,
            tooltip,
            target: None,
            history,
            doc_location: None,
            children: Vec::new(),
            structured_children: None,
        })
    }
}

pub(super) fn add_to_hyperlink(hyperlink: &mut Hyperlink, child: InlineNode) {
    let is_run = matches!(child, InlineNode::Run(_));
    if is_run {
        hyperlink.children.push(child.clone());
    }
    if !is_run || hyperlink.structured_children.is_some() {
        let structured = hyperlink
            .structured_children
            .get_or_insert_with(|| hyperlink.children.clone());
        structured.push(child);
    }
}

impl ProjectionHooks for Hooks {
    fn family(&self) -> ProjectionFamily {
        ProjectionFamily::Fields
    }

    fn lower(
        &self,
        context: &mut ProjectionContext<'_, '_>,
        story: &mut StoryPosition<'_>,
        input: LoweringInput<'_>,
    ) -> Result<Lowered, ProjectionError> {
        let paragraph_attrs = story.state.attributes.clone();
        match input.kind {
            "opaque" if opaque_type(input.payload) == Some("pageBreak") => {
                Ok(Lowered::Blocks(StoryProjection {
                    blocks: vec![BlockContent::Paragraph(Arc::new(
                        breaks::page_break_paragraph(),
                    ))],
                    paragraph_session_keys: vec![String::new()],
                    ..StoryProjection::default()
                }))
            }
            "image" => Ok(Lowered::Inline(vec![runs::inline(
                drawings::image_run_from_payload(
                    context,
                    input.payload,
                    &input.segment.attributes,
                )?,
            )])),
            "shape" => Ok(Lowered::Inline(vec![runs::inline(
                drawings::shape_run_from_payload(
                    context,
                    &story.state,
                    &paragraph_attrs,
                    input.payload,
                    &input.segment.attributes,
                )?,
            )])),
            "opaqueDrawing" => Ok(Lowered::Inline(
                drawings::opaque_drawing_run_from_payload(
                    context,
                    &story.state,
                    &paragraph_attrs,
                    input.payload,
                    &input.segment.attributes,
                )?
                .map(runs::inline)
                .into_iter()
                .collect(),
            )),
            "horizontalRule" => Ok(Lowered::Inline(vec![runs::inline(
                drawings::horizontal_rule_run(
                    context,
                    &story.state,
                    &paragraph_attrs,
                    input.payload,
                    &input.segment.attributes,
                )?,
            )])),
            "chart" => Ok(Lowered::Inline(
                drawings::chart_run_from_payload(
                    context,
                    input.payload,
                    &input.segment.attributes,
                )?
                .map(runs::inline)
                .into_iter()
                .collect(),
            )),
            "field"
                if super::attr_string(input.payload, "modelKind") != Some("commentReference") =>
            {
                Ok(Lowered::Inline(vec![
                    docx_parse::paragraph::ParagraphContent::Inline(fields::field_from_payload(
                        context,
                        &story.state,
                        &paragraph_attrs,
                        input.payload,
                        &input.segment.attributes,
                    )?),
                ]))
            }
            "math" => Ok(Lowered::Inline(vec![
                docx_parse::paragraph::ParagraphContent::Inline(fields::math_from_payload(
                    input.payload,
                )),
            ])),
            "noteRef" => Ok(Lowered::Inline(vec![runs::inline(fields::note_ref_run(
                input.payload,
                &input.segment.attributes,
            )?)])),
            "tab" => Ok(Lowered::Inline(vec![runs::inline(fields::tab_run(
                context,
                story,
                &paragraph_attrs,
                &input.segment.attributes,
                None,
            )?)])),
            "break" => Ok(Lowered::Inline(vec![runs::inline(
                fields::break_run_inline(
                    context,
                    story,
                    &paragraph_attrs,
                    &input.segment.attributes,
                    None,
                )?,
            )])),
            "sdt" => Ok(Lowered::Inline(vec![
                docx_parse::paragraph::ParagraphContent::Inline(InlineNode::InlineSdt(Box::new(
                    sdt::inline_sdt_from_payload(context, story, input.payload, &paragraph_attrs)?,
                ))),
            ])),
            _ => Ok(Lowered::Deferred),
        }
    }

    fn wrap(
        &self,
        _context: &mut ProjectionContext<'_, '_>,
        story: &mut StoryPosition<'_>,
        segment: &StorySegment,
        _lowered: &mut Lowered,
    ) -> Result<(), ProjectionError> {
        if matches!(segment.content, SegmentContent::Text(_)) {
            return Ok(());
        }
        let untracked_note_ref = matches!(
            &segment.content,
            SegmentContent::OtherEmbed { kind, .. } if kind == "noteRef"
        ) && !super::story::has_mark(segment, "ins")
            && !super::story::has_mark(segment, "del");
        for mark in MARKS
            .iter()
            .copied()
            .filter(|mark| super::story::has_mark(segment, mark))
        {
            if mark == "hyperlink" && untracked_note_ref {
                continue;
            }
            story.defer_here(self.family(), mark);
        }
        Ok(())
    }

    fn finish_paragraph(
        &self,
        _context: &mut ProjectionContext<'_, '_>,
        _story: &mut StoryPosition<'_>,
        _properties: Option<&ParagraphProperties>,
        source: Option<&Paragraph>,
        paragraph: &mut Paragraph,
    ) -> Result<(), ProjectionError> {
        if let Some(rendered_break) = source.and_then(|source| source.rendered_page_break_before) {
            paragraph.rendered_page_break_before = Some(rendered_break);
        }
        Ok(())
    }
}
