use std::collections::BTreeSet;
use std::sync::Arc;

use docx_parse::BlockContent;
use docx_parse::inline::{InlineNode, RunContent};
use docx_parse::paragraph::{Paragraph, ParagraphContent};
use docx_parse::s9::{S9DocumentBodyWire, S9SectionWire};
use docx_parse::section::SectionProperties;
use serde_json::{Map, Value};
use yrs::Any;

use super::{
    Lowered, LoweringInput, ProjectionContext, ProjectionError, ProjectionFamily, ProjectionHooks,
    StoryPosition, StoryProjection, attr_string, sdt, story,
};
use crate::{EditingDoc, ParagraphProperties};

pub(super) struct Hooks;

#[derive(Default)]
pub(super) struct StoryData;

pub(super) fn project_root(story_id: &str, blocks: &[BlockContent]) -> StoryProjection {
    StoryProjection {
        story_id: story_id.to_owned(),
        blocks: blocks.to_vec(),
        ..StoryProjection::default()
    }
}

pub(super) fn restore_note_marks(projected: &mut [BlockContent], base: &[BlockContent]) {
    if has_note_mark(projected) {
        return;
    }
    let opening = base
        .iter()
        .find_map(|block| match block {
            BlockContent::Paragraph(paragraph) => Some(paragraph.content.as_slice()),
            _ => None,
        })
        .unwrap_or(&[]);
    let end = opening
        .iter()
        .position(|child| !is_note_mark(child))
        .unwrap_or(opening.len());
    let marks = &opening[..end];
    if marks.is_empty() {
        return;
    }
    let Some(BlockContent::Paragraph(target)) = projected
        .iter_mut()
        .find(|block| matches!(block, BlockContent::Paragraph(_)))
    else {
        return;
    };
    let paragraph = Arc::make_mut(target);
    let mut content = Vec::with_capacity(marks.len() + paragraph.content.len());
    content.extend_from_slice(marks);
    content.append(&mut paragraph.content);
    paragraph.content = content;
}

fn is_note_mark(content: &ParagraphContent) -> bool {
    let ParagraphContent::Inline(InlineNode::Run(run)) = content else {
        return false;
    };
    !run.content.is_empty()
        && run.content.iter().all(|item| {
            matches!(
                item,
                RunContent::FootnoteRefMark
                    | RunContent::EndnoteRefMark
                    | RunContent::Separator
                    | RunContent::ContinuationSeparator
            )
        })
}

fn has_note_mark(blocks: &[BlockContent]) -> bool {
    blocks.iter().any(|block| match block {
        BlockContent::Paragraph(paragraph) => paragraph.content.iter().any(is_note_mark),
        BlockContent::BlockSdt(sdt) => has_note_mark(&sdt.content),
        BlockContent::Table(table) => table
            .rows
            .iter()
            .any(|row| row.cells.iter().any(|cell| has_note_mark(&cell.content))),
        BlockContent::RawXml(_) => false,
    })
}

pub(super) fn assemble_body_sections(
    doc: &EditingDoc,
    body: &mut S9DocumentBodyWire,
    source_body: &S9DocumentBodyWire,
    body_keys: &[String],
    override_sections: bool,
) -> Result<(), ProjectionError> {
    if override_sections {
        let len = body.content.len();
        if body
            .sections
            .iter()
            .flatten()
            .any(|section| section.content_start > section.content_end || section.content_end > len)
        {
            return Err(ProjectionError::InvalidInput(
                "host.sections has an invalid content range".to_owned(),
            ));
        }
        return Ok(());
    }
    let Ok(live_sections) = doc.list_sections() else {
        story::clamp_sections(body);
        return Ok(());
    };
    if live_sections.is_empty() {
        story::clamp_sections(body);
        return Ok(());
    }

    let source_final = source_body
        .final_section_properties
        .as_ref()
        .and_then(|props| serde_json::to_value(props).ok())
        .unwrap_or_else(|| Value::Object(Map::new()));
    let live_final = &live_sections[live_sections.len() - 1].authored;
    let final_section_changes = !section_json_equal(&source_final, live_final);

    let mut source_by_key: Vec<(String, Value)> = Vec::new();
    let mut source_para_index = 0usize;
    for block in &source_body.content {
        if let BlockContent::Paragraph(paragraph) = block {
            let key = paragraph
                .para_id
                .as_ref()
                .filter(|id| !id.is_empty() && paragraph.repeated_para_id != Some(true))
                .cloned()
                .unwrap_or_else(|| format!("body:p{source_para_index}"));
            source_para_index += 1;
            if let Some(section) = &paragraph.section_properties
                && let Ok(val) = serde_json::to_value(section)
            {
                source_by_key.push((key, val));
            }
        }
    }

    let mid_section_changes = live_sections[..live_sections.len() - 1]
        .iter()
        .any(|section| {
            let source_props = source_by_key
                .iter()
                .find(|(key, _)| key == &section.closing_paragraph_id)
                .map(|(_, val)| val);
            match source_props {
                Some(src) => !section_json_equal(src, &section.authored),
                None => true,
            }
        })
        || source_by_key.len() != live_sections.len() - 1;

    if final_section_changes || mid_section_changes {
        let mut key_to_block: Vec<(String, usize)> = Vec::new();
        let mut p_idx = 0usize;
        for (block_idx, block) in body.content.iter().enumerate() {
            if matches!(block, BlockContent::Paragraph(_)) {
                if let Some(key) = body_keys.get(p_idx) {
                    key_to_block.push((key.clone(), block_idx));
                }
                p_idx += 1;
            }
        }
        let mut start = 0usize;
        let mut projected_sections = Vec::with_capacity(live_sections.len());
        for section in &live_sections {
            let end = if section.closing_paragraph_id == "final" {
                body.content.len()
            } else {
                key_to_block
                    .iter()
                    .find(|(key, _)| key == &section.closing_paragraph_id)
                    .map_or(start, |(_, idx)| idx + 1)
            };
            let properties = serde_json::from_value::<SectionProperties>(section.resolved.clone())
                .unwrap_or_default();
            projected_sections.push(S9SectionWire {
                id: Some(section.closing_paragraph_id.clone()),
                properties,
                content_start: start,
                content_end: end.max(start).min(body.content.len()),
            });
            start = end.max(start).min(body.content.len());
        }
        body.sections = Some(projected_sections);
        if final_section_changes {
            let host_final = body
                .final_section_properties
                .as_ref()
                .and_then(|props| serde_json::to_value(props).ok())
                .unwrap_or_else(|| Value::Object(Map::new()));
            let merged = with_host_section_changes(live_final, &source_final, &host_final);
            if let Ok(props) = serde_json::from_value::<SectionProperties>(merged) {
                body.final_section_properties = Some(props);
            }
        }
    } else if let Some(sections) = &mut body.sections {
        let len = body.content.len();
        for section in sections.iter_mut() {
            section.content_start = section.content_start.min(len);
            section.content_end = section.content_end.min(len);
        }
    }
    Ok(())
}

fn with_host_section_changes(authored: &Value, source: &Value, host: &Value) -> Value {
    let mut merged = authored.as_object().cloned().unwrap_or_default();
    let source_obj = source.as_object();
    let host_obj = host.as_object();
    let mut keys: BTreeSet<&str> = BTreeSet::new();
    if let Some(obj) = source_obj {
        keys.extend(obj.keys().map(String::as_str));
    }
    if let Some(obj) = host_obj {
        keys.extend(obj.keys().map(String::as_str));
    }
    for key in keys {
        let s = source_obj.and_then(|o| o.get(key));
        let h = host_obj.and_then(|o| o.get(key));
        let a = authored.as_object().and_then(|o| o.get(key));
        if opt_json_equal(h, s) || !opt_json_equal(a, s) {
            continue;
        }
        match h {
            None => {
                merged.remove(key);
            }
            Some(val) => {
                merged.insert(key.to_owned(), val.clone());
            }
        }
    }
    Value::Object(merged)
}

fn opt_json_equal(left: Option<&Value>, right: Option<&Value>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(l), Some(r)) => section_json_equal(l, r),
        _ => false,
    }
}

fn section_json_equal(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(l), Value::Number(r)) => l.as_f64() == r.as_f64(),
        (Value::Array(l), Value::Array(r)) => {
            l.len() == r.len() && l.iter().zip(r).all(|(a, b)| section_json_equal(a, b))
        }
        (Value::Object(l), Value::Object(r)) => {
            l.len() == r.len()
                && l.iter()
                    .all(|(k, v)| r.get(k).is_some_and(|rv| section_json_equal(v, rv)))
        }
        _ => left == right,
    }
}

impl ProjectionHooks for Hooks {
    fn family(&self) -> ProjectionFamily {
        ProjectionFamily::StoriesAux
    }

    fn lower(
        &self,
        context: &mut ProjectionContext<'_, '_>,
        story: &mut StoryPosition<'_>,
        input: LoweringInput<'_>,
    ) -> Result<Lowered, ProjectionError> {
        match input.kind {
            "blockSdt" => Ok(Lowered::Blocks(sdt::block_sdt_from_payload(
                context,
                story,
                input.payload,
            )?)),
            "opaque" if story::opaque_type(input.payload) == Some("blockSdt") => Ok(
                Lowered::Blocks(sdt::opaque_block_sdt(context, story).unwrap_or_default()),
            ),
            _ => Ok(Lowered::Deferred),
        }
    }

    fn finish_paragraph(
        &self,
        _context: &mut ProjectionContext<'_, '_>,
        story: &mut StoryPosition<'_>,
        properties: Option<&ParagraphProperties>,
        _source: Option<&Paragraph>,
        paragraph: &mut Paragraph,
    ) -> Result<(), ProjectionError> {
        if matches!(
            properties.and_then(|properties| crate::resolve_list_identity(&properties.values)),
            Some(crate::ListIdentity::Created { .. })
        ) {
            story.result.defer(
                self.family(),
                crate::LIST_DEF,
                story.id,
                Some(story.state.paragraph_index),
            );
        }
        if let Some(values) = properties.map(|p| &p.values) {
            if let Some(sect_pr) = values
                .get("sectPr")
                .filter(|v| !matches!(v, Any::Null | Any::Undefined))
            {
                let json = serde_json::to_value(sect_pr).unwrap_or(Value::Null);
                if let Ok(section) = serde_json::from_value::<SectionProperties>(json) {
                    paragraph.section_properties = Some(section);
                }
            } else if let Some(break_type) =
                attr_string(values, "sectionBreakType").filter(|s| !s.is_empty())
            {
                paragraph.section_properties = Some(SectionProperties {
                    section_start: Some(break_type.to_owned()),
                    ..SectionProperties::default()
                });
            }
        }
        Ok(())
    }
}
