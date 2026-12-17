use docx_parse::formatting::TextFormatting;
use docx_parse::inline::{
    ComplexField, ComplexFieldType, InlineNode, MathEquation, MathType, Run, RunContent, RunType,
    SimpleField, SimpleFieldType, StructuredFieldTree,
};
use docx_parse::paragraph::{Paragraph, ParagraphContent};
use serde_json::Value;
use yrs::Any;

use super::boundaries::run_content_length;
use super::drawings::resolve_media_in_value;
use super::{
    Attrs, ProjectionContext, ProjectionError, StoryPosition, StoryState, attr_string, decode,
    markers_dispatch, runs,
};

fn any_str(value: Option<&Any>) -> Option<&str> {
    crate::read_types::payload_str(value)
}

fn non_empty_str(value: Option<&Any>) -> Option<String> {
    any_str(value).filter(|s| !s.is_empty()).map(str::to_owned)
}

pub(super) fn field_from_payload(
    context: &mut ProjectionContext<'_, '_>,
    state: &StoryState,
    paragraph_attrs: &Attrs,
    payload: &Attrs,
    attributes: &Attrs,
) -> Result<InlineNode, ProjectionError> {
    if let Some(field_data) = attr_string(payload, "fieldData")
        && field_data.len() <= 2_000_000
        && let Ok(mut value) = serde_json::from_str::<Value>(field_data)
    {
        if field_data.contains("\"media:") {
            resolve_media_in_value(context, &mut value)?;
        }
        let kind = value.get("type").and_then(Value::as_str).map(str::to_owned);
        let valid = match kind.as_deref() {
            Some("simpleField") => {
                value.get("instruction").is_some_and(Value::is_string)
                    && value.get("content").is_some_and(Value::is_array)
            }
            Some("complexField") => {
                value.get("instruction").is_some_and(Value::is_string)
                    && value.get("fieldResult").is_some_and(Value::is_array)
            }
            _ => false,
        };
        if valid {
            if let Some(display_mode) = attr_string(payload, "displayMode")
                && let Some(tree) = value.get_mut("fieldTree").and_then(Value::as_object_mut)
            {
                tree.insert(
                    "displayMode".to_owned(),
                    Value::String(display_mode.to_owned()),
                );
            }
            if kind.as_deref() == Some("simpleField")
                && let Ok(field) = serde_json::from_value::<SimpleField>(value.clone())
            {
                return Ok(InlineNode::SimpleField(Box::new(field)));
            }
            if kind.as_deref() == Some("complexField")
                && let Ok(field) = serde_json::from_value::<ComplexField>(value)
            {
                return Ok(InlineNode::ComplexField(Box::new(field)));
            }
        }
    }

    let live_props = runs::attributes(attributes)?;
    let formatting = runs::make_run_formatting(context, state, paragraph_attrs, &live_props, None)?;
    let display_run = Run {
        node_type: RunType::Run,
        formatting,
        property_changes: None,
        content: vec![RunContent::Text {
            text: attr_string(payload, "displayText").unwrap_or("").to_owned(),
            preserve_space: None,
        }],
        direction_scopes: Vec::new(),
    };
    let instruction = attr_string(payload, "instruction").unwrap_or("").to_owned();
    let field_type =
        non_empty_str(payload.get("fieldType")).unwrap_or_else(|| "UNKNOWN".to_owned());
    let fld_lock = matches!(payload.get("fldLock"), Some(Any::Bool(true))).then_some(true);
    let dirty = matches!(payload.get("dirty"), Some(Any::Bool(true))).then_some(true);
    let display_mode =
        non_empty_str(payload.get("displayMode")).unwrap_or_else(|| "result".to_owned());
    let field_tree = Some(StructuredFieldTree {
        version: Some(1.0),
        code: None,
        result: None,
        children: None,
        display_mode: Some(display_mode),
    });

    if attr_string(payload, "fieldKind") == Some("complex") {
        Ok(InlineNode::ComplexField(Box::new(ComplexField {
            node_type: ComplexFieldType::ComplexField,
            instruction,
            field_type,
            field_code: Vec::new(),
            field_result: vec![display_run],
            formatting: None,
            fld_lock,
            dirty,
            raw_form_data_xml: None,
            source_run_xml: None,
            source_run_digest: None,
            structured_code: None,
            structured_result: None,
            field_tree,
            direction_scopes: Vec::new(),
        })))
    } else {
        Ok(InlineNode::SimpleField(Box::new(SimpleField {
            node_type: SimpleFieldType::SimpleField,
            instruction,
            field_type,
            content: vec![display_run],
            fld_lock,
            dirty,
            structured_result: None,
            field_tree,
        })))
    }
}

pub(super) fn math_from_payload(payload: &Attrs) -> InlineNode {
    InlineNode::Math(MathEquation {
        node_type: MathType::MathEquation,
        display: non_empty_str(payload.get("display")).unwrap_or_else(|| "inline".to_owned()),
        omml_xml: attr_string(payload, "ommlXml").unwrap_or("").to_owned(),
        plain_text: non_empty_str(payload.get("plainText")),
    })
}

pub(super) fn note_ref_run(payload: &Attrs, attributes: &Attrs) -> Result<Run, ProjectionError> {
    let custom_mark_follows = match payload.get("customMarkFollows") {
        Some(Any::Bool(value)) => Some(*value),
        _ => None,
    };
    let entry = if let Some(footnote) = payload.get("footnoteRefId") {
        RunContent::FootnoteRef {
            id: markers_dispatch::any_revision_id(footnote),
            custom_mark_follows,
        }
    } else {
        let endnote = payload.get("endnoteRefId");
        RunContent::EndnoteRef {
            id: endnote.map_or(0.0, markers_dispatch::any_revision_id),
            custom_mark_follows,
        }
    };
    let live_props = runs::attributes(attributes)?;
    Ok(Run {
        node_type: RunType::Run,
        formatting: None,
        property_changes: None,
        content: vec![entry],
        direction_scopes: decode(live_props.get("directionScopes"))?.unwrap_or_default(),
    })
}

pub(super) fn tab_run(
    context: &mut ProjectionContext<'_, '_>,
    story: &mut StoryPosition<'_>,
    paragraph_attrs: &Attrs,
    attributes: &Attrs,
    source: Option<&TextFormatting>,
) -> Result<Run, ProjectionError> {
    let live_props = runs::attributes(attributes)?;
    let formatting =
        runs::make_run_formatting(context, &story.state, paragraph_attrs, &live_props, source)?;
    let property_changes = markers_dispatch::run_property_changes(
        context,
        story,
        paragraph_attrs,
        attributes,
        source,
    )?;
    Ok(Run {
        node_type: RunType::Run,
        formatting,
        property_changes,
        content: vec![RunContent::Tab],
        direction_scopes: decode(live_props.get("directionScopes"))?.unwrap_or_default(),
    })
}

pub(super) fn break_run_inline(
    context: &mut ProjectionContext<'_, '_>,
    story: &mut StoryPosition<'_>,
    paragraph_attrs: &Attrs,
    attributes: &Attrs,
    source: Option<&TextFormatting>,
) -> Result<Run, ProjectionError> {
    let live_props = runs::attributes(attributes)?;
    let property_changes = markers_dispatch::run_property_changes(
        context,
        story,
        paragraph_attrs,
        attributes,
        source,
    )?;
    Ok(Run {
        node_type: RunType::Run,
        formatting: None,
        property_changes,
        content: vec![RunContent::Break {
            break_type: None,
            clear: None,
        }],
        direction_scopes: decode(live_props.get("directionScopes"))?.unwrap_or_default(),
    })
}

pub(super) fn restore_line_breaks(content: &mut [ParagraphContent], source: Option<&Paragraph>) {
    let Some(source) = source else {
        return;
    };
    fn collect_runs<'a>(content: &'a [ParagraphContent], out: &mut Vec<&'a Run>) {
        fn visit_inline<'a>(node: &'a InlineNode, out: &mut Vec<&'a Run>) {
            match node {
                InlineNode::Run(run) => out.push(run),
                InlineNode::Hyperlink(link) => {
                    for child in link
                        .structured_children
                        .as_deref()
                        .unwrap_or(&link.children)
                    {
                        visit_inline(child, out);
                    }
                }
                InlineNode::InlineSdt(sdt) => {
                    for child in &sdt.content {
                        visit_inline(child, out);
                    }
                }
                InlineNode::Tracked(tracked) => {
                    for child in &tracked.content {
                        visit_inline(child, out);
                    }
                }
                _ => {}
            }
        }
        for item in content {
            match item {
                ParagraphContent::Inline(node) => visit_inline(node, out),
                ParagraphContent::Tracked(tracked) => {
                    for child in &tracked.content {
                        visit_inline(child, out);
                    }
                }
                _ => {}
            }
        }
    }

    fn collect_runs_mut<'a>(content: &'a mut [ParagraphContent], out: &mut Vec<&'a mut Run>) {
        fn visit_inline<'a>(node: &'a mut InlineNode, out: &mut Vec<&'a mut Run>) {
            match node {
                InlineNode::Run(run) => out.push(run),
                InlineNode::Hyperlink(link) => {
                    for child in link
                        .structured_children
                        .as_mut()
                        .unwrap_or(&mut link.children)
                    {
                        visit_inline(child, out);
                    }
                }
                InlineNode::InlineSdt(sdt) => {
                    for child in &mut sdt.content {
                        visit_inline(child, out);
                    }
                }
                InlineNode::Tracked(tracked) => {
                    for child in &mut tracked.content {
                        visit_inline(child, out);
                    }
                }
                _ => {}
            }
        }
        for item in content {
            match item {
                ParagraphContent::Inline(node) => visit_inline(node, out),
                ParagraphContent::Tracked(tracked) => {
                    for child in &mut tracked.content {
                        visit_inline(child, out);
                    }
                }
                _ => {}
            }
        }
    }

    let mut source_runs = Vec::new();
    collect_runs(&source.content, &mut source_runs);
    let has_line_breaks = source_runs.iter().any(|run| {
        run.content.iter().any(|entry| {
            matches!(entry, RunContent::Break { .. }) && run_content_length(entry) == 1
        })
    });
    if !has_line_breaks {
        return;
    }

    let source_chars = runs::runs_flat_chars(&source_runs);
    let mut target_runs = Vec::new();
    collect_runs_mut(content, &mut target_runs);
    let target_refs: Vec<&Run> = target_runs.iter().map(|r| &**r).collect();
    let target_chars = runs::runs_flat_chars(&target_refs);
    let matches = runs::text_matches(&source_chars, &target_chars);

    let mut breaks = std::collections::BTreeMap::new();
    let mut offset = 0usize;
    for run in &source_runs {
        for entry in &run.content {
            let width = run_content_length(entry);
            if matches!(entry, RunContent::Break { .. })
                && width == 1
                && let Some(m) = matches
                    .iter()
                    .find(|m| m.old.start <= offset && offset < m.old.end)
            {
                breaks.insert(m.new.start + (offset - m.old.start), entry.clone());
            }
            offset += width;
        }
    }
    if breaks.is_empty() {
        return;
    }
    let mut offset = 0usize;
    for run in target_runs {
        for entry in &mut run.content {
            let width = run_content_length(entry);
            if matches!(entry, RunContent::Break { .. })
                && width == 1
                && let Some(original) = breaks.get(&offset)
            {
                *entry = original.clone();
            }
            offset += width;
        }
    }
}
