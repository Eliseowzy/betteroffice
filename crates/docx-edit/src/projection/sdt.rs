use std::sync::Arc;

use docx_parse::block::{BlockContent, BlockSdt};
use docx_parse::formatting::{FontFamily, TextFormatting};
use docx_parse::inline::{
    InlineNode, InlineSdt, InlineSdtType, Run, RunContent, RunType, SdtDataBinding, SdtListItem,
    SdtProperties,
};
use docx_parse::paragraph::{Paragraph, ParagraphContent};
use serde_json::Value;
use yrs::Any;

use super::{
    Attrs, ProjectionContext, ProjectionError, StoryPosition, StoryProjection, StoryState,
    attr_string, drawings, paragraph, story,
};
use crate::{SegmentContent, StorySegment};

const MAX_PROPERTIES_JSON: usize = 1_000_000;

enum ContentControlValue {
    Dropdown(String),
    Checkbox(bool),
    Date(String),
}

pub(super) fn sdt_attrs_to_props(payload: &Attrs) -> SdtProperties {
    let mut props = SdtProperties {
        sdt_type: attr_string(payload, "sdtType")
            .unwrap_or("richText")
            .to_owned(),
        id: payload.get("id").and_then(any_num),
        alias: non_null_string(payload.get("alias")),
        tag: non_null_string(payload.get("tag")),
        lock: non_null_string(payload.get("lock")),
        placeholder: non_null_string(payload.get("placeholder")),
        showing_placeholder: payload
            .get("showingPlaceholder")
            .and_then(any_bool)
            .filter(|&showing| showing),
        date_format: non_null_string(payload.get("dateFormat")),
        list_items: None,
        checked: payload.get("checked").and_then(any_bool),
        run_properties: None,
        temporary: None,
        label: None,
        tab_index: None,
        multi_line: payload.get("multiLine").and_then(any_bool),
        date_state: None,
        list_last_value: None,
        checked_state: None,
        unchecked_state: None,
        gallery: None,
        appearance: None,
        color: None,
        control_state: None,
        repeating_section: None,
        repeating_section_item: None,
        data_binding: None,
        raw_properties_xml: non_null_string(payload.get("rawPropertiesXml")),
        raw_end_properties_xml: non_null_string(payload.get("rawEndPropertiesXml")),
    };
    if let Some(raw) = attr_string(payload, "listItems").filter(|s| !s.is_empty())
        && let Ok(parsed) = serde_json::from_str::<Vec<SdtListItem>>(raw)
    {
        props.list_items = Some(parsed);
    }
    if let Some(raw) = attr_string(payload, "dataBinding").filter(|s| !s.is_empty())
        && let Ok(parsed) = serde_json::from_str::<SdtDataBinding>(raw)
    {
        props.data_binding = Some(parsed);
    }
    props
}

pub(super) fn inline_sdt_from_payload(
    context: &mut ProjectionContext<'_, '_>,
    story: &mut StoryPosition<'_>,
    payload: &Attrs,
    paragraph_attrs: &Attrs,
) -> Result<InlineSdt, ProjectionError> {
    let mut properties = sdt_attrs_to_props(payload);
    if let Some(raw) = attr_string(payload, "propertiesJson")
        && raw.len() <= MAX_PROPERTIES_JSON
        && let Ok(mut parsed) = serde_json::from_str::<Value>(raw)
    {
        if raw.contains("\"media:\"") {
            drawings::resolve_media_in_value(context, &mut parsed)?;
        }
        if parsed
            .as_object()
            .and_then(|obj| obj.get("sdtType"))
            .and_then(Value::as_str)
            .is_some()
            && let Ok(props) = serde_json::from_value::<SdtProperties>(parsed)
        {
            properties = props;
        }
    }

    let mut segments = Vec::new();
    if let Some(Any::Array(entries)) = payload.get("content") {
        for raw in entries.iter() {
            let Any::Map(entry) = raw else { continue };
            let Some(kind) = entry.get("kind").and_then(any_str) else {
                continue;
            };
            let attrs = match entry.get("attrs") {
                Some(Any::Map(map)) => map
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect::<Attrs>(),
                _ => Attrs::new(),
            };
            if kind == "text" {
                let Some(text) = entry.get("text").and_then(any_str) else {
                    continue;
                };
                segments.push(StorySegment {
                    content: SegmentContent::Text(text.to_owned()),
                    attributes: attrs,
                });
            } else {
                let nested_payload = match entry.get("payload") {
                    Some(Any::Map(map)) => map
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect::<Attrs>(),
                    _ => Attrs::new(),
                };
                segments.push(StorySegment {
                    content: SegmentContent::OtherEmbed {
                        kind: kind.to_owned(),
                        payload: nested_payload,
                    },
                    attributes: attrs,
                });
            }
        }
    }

    let built = story::build_nested_inline_content(context, story, &segments, paragraph_attrs)?;
    let mut content = inline_sdt_content(built);
    if let Some(authored) = content_control_value(payload.get("value"))
        && let Ok((next_props, next_blocks)) = apply_content_control_value(&properties, &authored)
    {
        properties = next_props;
        content = match next_blocks.into_iter().next() {
            Some(BlockContent::Paragraph(paragraph)) => {
                inline_sdt_content(paragraph.content.clone())
            }
            _ => Vec::new(),
        };
    }

    Ok(InlineSdt {
        node_type: InlineSdtType::InlineSdt,
        properties,
        content,
    })
}

pub(super) fn block_sdt_from_payload(
    context: &mut ProjectionContext<'_, '_>,
    story: &StoryPosition<'_>,
    payload: &Attrs,
) -> Result<StoryProjection, ProjectionError> {
    let child_story = attr_string(payload, "story");
    let mut result = StoryProjection::default();
    let child_content = if let Some(child_id) = child_story
        && crate::story_ref(context.txn, child_id).is_ok()
    {
        let state = StoryState {
            table_paragraph_formatting: story.state.table_paragraph_formatting.clone(),
            table_run_formatting: story.state.table_run_formatting.clone(),
            in_table_cell: story.state.in_table_cell,
            ..StoryState::default()
        };
        let projected = context.project_content_story(child_id, state)?;
        result.deferred.extend(projected.deferred.iter().cloned());
        result
            .session_revision_placeholders
            .extend(projected.session_revision_placeholders.iter().cloned());
        result
            .created_list_sites
            .extend(projected.created_list_sites.iter().cloned());
        projected.blocks.clone()
    } else {
        Vec::new()
    };

    let mut properties = sdt_attrs_to_props(payload);
    let mut content = child_content;
    if let Some(authored) = content_control_value(payload.get("value"))
        && let Ok((next_props, next_blocks)) = apply_content_control_value(&properties, &authored)
    {
        properties = next_props;
        content = carry_paragraph_identities(next_blocks, &content);
    }

    result
        .blocks
        .push(BlockContent::BlockSdt(Arc::new(BlockSdt {
            node_type: "blockSdt".to_owned(),
            properties,
            content,
        })));
    Ok(result)
}

pub(super) fn opaque_block_sdt(
    context: &ProjectionContext<'_, '_>,
    story: &StoryPosition<'_>,
) -> Option<StoryProjection> {
    let base = context.source.blocks.get(story.result.blocks.len())?;
    matches!(base, BlockContent::BlockSdt(_)).then(|| StoryProjection {
        blocks: vec![base.clone()],
        ..StoryProjection::default()
    })
}

fn carry_paragraph_identities(
    replacement: Vec<BlockContent>,
    replaced: &[BlockContent],
) -> Vec<BlockContent> {
    let previous: Vec<&Paragraph> = replaced
        .iter()
        .filter_map(|block| match block {
            BlockContent::Paragraph(paragraph) => Some(paragraph.as_ref()),
            _ => None,
        })
        .collect();
    let mut index = 0;
    replacement
        .into_iter()
        .map(|block| match block {
            BlockContent::Paragraph(paragraph) => {
                let source = previous.get(index).copied();
                index += 1;
                let Some(source) = source else {
                    return BlockContent::Paragraph(paragraph);
                };
                if source.para_id.as_deref().is_none_or(str::is_empty) {
                    return BlockContent::Paragraph(paragraph);
                }
                let mut next = (*paragraph).clone();
                next.para_id = source.para_id.clone();
                next.source_ordinal = source.source_ordinal;
                BlockContent::Paragraph(Arc::new(next))
            }
            other => other,
        })
        .collect()
}

fn inline_sdt_content(content: Vec<ParagraphContent>) -> Vec<InlineNode> {
    content
        .into_iter()
        .filter_map(|child| match child {
            ParagraphContent::Inline(
                node @ (InlineNode::Run(_)
                | InlineNode::Hyperlink(_)
                | InlineNode::SimpleField(_)
                | InlineNode::ComplexField(_)
                | InlineNode::InlineSdt(_)
                | InlineNode::Math(_)),
            ) => Some(node),
            ParagraphContent::Tracked(change) => Some(InlineNode::Tracked(Box::new(change))),
            _ => None,
        })
        .collect()
}

fn content_control_value(value: Option<&Any>) -> Option<ContentControlValue> {
    let Any::Map(map) = value? else {
        return None;
    };
    match map.get("kind").and_then(any_str)? {
        "checkbox" => match map.get("checked")? {
            Any::Bool(checked) => Some(ContentControlValue::Checkbox(*checked)),
            _ => None,
        },
        "dropdown" => Some(ContentControlValue::Dropdown(
            map.get("value").and_then(any_str)?.to_owned(),
        )),
        "date" => Some(ContentControlValue::Date(
            map.get("date").and_then(any_str)?.to_owned(),
        )),
        _ => None,
    }
}

fn apply_content_control_value(
    props: &SdtProperties,
    value: &ContentControlValue,
) -> Result<(SdtProperties, Vec<BlockContent>), ()> {
    let raw = props.raw_properties_xml.as_deref().unwrap_or("");
    match value {
        ContentControlValue::Dropdown(selected) => {
            if props.sdt_type != "dropDownList" && props.sdt_type != "comboBox" {
                return Err(());
            }
            let found = props.list_items.as_ref().and_then(|items| {
                items
                    .iter()
                    .enumerate()
                    .find(|(_, item)| item.value == *selected || item.display_text == *selected)
            });
            if found.is_none() && props.sdt_type == "dropDownList" {
                return Err(());
            }
            let stored_value = found
                .map(|(_, item)| item.value.clone())
                .unwrap_or_else(|| selected.clone());
            let display_text = found
                .map(|(_, item)| item.display_text.clone())
                .unwrap_or_else(|| selected.clone());
            let selected_index = found.map(|(index, _)| index as f64);
            let element = if props.sdt_type == "comboBox" {
                "w:comboBox"
            } else {
                "w:dropDownList"
            };
            let next_raw = set_attr(raw, element, "w:lastValue", &escape_xml_attr(&stored_value));
            let mut next = without_placeholder(props, &next_raw);
            next.list_last_value = Some(stored_value.clone());
            let mut state = props.control_state.clone().unwrap_or_default();
            state.value = Some(display_text.clone());
            state.selected_value = Some(stored_value);
            state.selected_index = selected_index;
            state.placeholder = Some(false);
            next.control_state = Some(state);
            Ok((next, vec![display_paragraph(&display_text, None)]))
        }
        ContentControlValue::Checkbox(checked) => {
            if props.sdt_type != "checkbox" {
                return Err(());
            }
            read_attr(raw, "w14:checked", "w14:val").ok_or(())?;
            let state_el = if *checked {
                "w14:checkedState"
            } else {
                "w14:uncheckedState"
            };
            let glyph = code_point_char(
                read_attr(raw, state_el, "w14:val").as_deref(),
                if *checked { "☒" } else { "☐" },
            );
            let font = read_attr(raw, state_el, "w14:font");
            let next_raw = set_attr(
                raw,
                "w14:checked",
                "w14:val",
                if *checked { "1" } else { "0" },
            );
            let mut next = without_placeholder(props, &next_raw);
            next.checked = Some(*checked);
            let mut state = props.control_state.clone().unwrap_or_default();
            state.checked = Some(*checked);
            state.value = Some(glyph.clone());
            state.placeholder = Some(false);
            next.control_state = Some(state);
            Ok((next, vec![display_paragraph(&glyph, font.as_deref())]))
        }
        ContentControlValue::Date(date) => {
            if props.sdt_type != "date" {
                return Err(());
            }
            let iso = date.get(..10).ok_or(())?;
            let (year, month, day) = parse_iso_date(iso).ok_or(())?;
            let full_date = format!("{iso}T00:00:00");
            let next_raw = set_attr(raw, "w:date", "w:fullDate", &full_date);
            let pattern = props
                .date_state
                .as_ref()
                .and_then(|state| state.format.clone())
                .or_else(|| props.date_format.clone())
                .or_else(|| read_attr(raw, "w:dateFormat", "w:val"));
            let display = format_sdt_date(year, month, day, pattern.as_deref());
            let mut next = without_placeholder(props, &next_raw);
            next.date_format = pattern.clone();
            let mut date_state = props.date_state.clone().unwrap_or_default();
            date_state.full_date = Some(full_date);
            date_state.format = pattern;
            next.date_state = Some(date_state);
            let mut state = props.control_state.clone().unwrap_or_default();
            state.value = Some(iso.to_owned());
            state.placeholder = Some(false);
            next.control_state = Some(state);
            Ok((next, vec![display_paragraph(&display, None)]))
        }
    }
}

fn display_paragraph(text: &str, font: Option<&str>) -> BlockContent {
    let content = if text.is_empty() {
        Vec::new()
    } else {
        let formatting = font.map(|name| TextFormatting {
            font_family: Some(FontFamily {
                ascii: Some(name.to_owned()),
                h_ansi: Some(name.to_owned()),
                east_asia: Some(name.to_owned()),
                cs: Some(name.to_owned()),
                ..FontFamily::default()
            }),
            ..TextFormatting::default()
        });
        vec![ParagraphContent::Inline(InlineNode::Run(Run {
            node_type: RunType::Run,
            formatting,
            property_changes: None,
            content: vec![RunContent::Text {
                text: text.to_owned(),
                preserve_space: None,
            }],
            direction_scopes: Vec::new(),
        }))]
    };
    BlockContent::Paragraph(Arc::new(paragraph::new(None, None, None, content)))
}

fn without_placeholder(props: &SdtProperties, next_raw: &str) -> SdtProperties {
    let cleaned = clear_showing_placeholder_xml(next_raw);
    let mut next = props.clone();
    next.showing_placeholder = Some(false);
    next.raw_properties_xml = (!cleaned.is_empty()).then_some(cleaned);
    next
}

fn clear_showing_placeholder_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(pos) = rest.find("<w:showingPlcHdr") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + "<w:showingPlcHdr".len()..];
        let boundary = after
            .bytes()
            .next()
            .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>'));
        if !boundary {
            out.push_str("<w:showingPlcHdr");
            rest = after;
            continue;
        }
        let Some(gt) = after.find('>') else {
            out.push_str(&rest[pos..]);
            return out;
        };
        if after[..gt].ends_with('/') {
            rest = &after[gt + 1..];
        } else if let Some(close) = after[gt + 1..].find("</w:showingPlcHdr>") {
            rest = &after[gt + 1 + close + "</w:showingPlcHdr>".len()..];
        } else {
            out.push_str(&rest[pos..]);
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn find_open_tag<'a>(xml: &'a str, element: &str) -> Option<(usize, usize, &'a str)> {
    let needle = format!("<{element}");
    let mut offset = 0;
    while let Some(rel) = xml[offset..].find(&needle) {
        let start = offset + rel;
        let after = start + needle.len();
        if xml
            .as_bytes()
            .get(after)
            .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>'))
        {
            let gt = xml[after..].find('>')? + after;
            return Some((start, gt + 1, &xml[start..=gt]));
        }
        offset = after;
    }
    None
}

fn read_attr(xml: &str, element: &str, attr: &str) -> Option<String> {
    let (_, _, tag) = find_open_tag(xml, element)?;
    let needle = format!("{attr}=\"");
    let mut offset = 0;
    while let Some(rel) = tag[offset..].find(&needle) {
        let start = offset + rel;
        let valid_before = start == 0
            || tag.as_bytes().get(start - 1).is_some_and(|b| {
                !b.is_ascii_alphanumeric() && *b != b'_' && *b != b':' && *b != b'-'
            });
        if valid_before {
            let val_start = start + needle.len();
            let val_end = tag[val_start..].find('"')? + val_start;
            return Some(tag[val_start..val_end].to_owned());
        }
        offset = start + needle.len();
    }
    None
}

fn set_attr(xml: &str, element: &str, attr: &str, value: &str) -> String {
    let Some((start, end, tag)) = find_open_tag(xml, element) else {
        return xml.to_owned();
    };
    let self_close = tag.ends_with("/>");
    let body = &tag[1..tag.len() - if self_close { 2 } else { 1 }];
    let needle = format!("{attr}=\"");
    let mut offset = 0;
    let mut replaced = None;
    while let Some(rel) = body[offset..].find(&needle) {
        let pos = offset + rel;
        let valid_before = pos == 0
            || body.as_bytes().get(pos - 1).is_some_and(|b| {
                !b.is_ascii_alphanumeric() && *b != b'_' && *b != b':' && *b != b'-'
            });
        if valid_before {
            let val_start = pos + needle.len();
            if let Some(val_rel) = body[val_start..].find('"') {
                let val_end = val_start + val_rel + 1;
                let mut next_body = String::with_capacity(body.len() + value.len());
                next_body.push_str(&body[..pos]);
                next_body.push_str(attr);
                next_body.push_str("=\"");
                next_body.push_str(value);
                next_body.push('"');
                next_body.push_str(&body[val_end..]);
                replaced = Some(next_body);
                break;
            }
        }
        offset = pos + needle.len();
    }
    let next_body = replaced.unwrap_or_else(|| format!("{body} {attr}=\"{value}\""));
    let mut out = String::with_capacity(xml.len() + value.len() + attr.len() + 4);
    out.push_str(&xml[..start]);
    out.push('<');
    out.push_str(&next_body);
    out.push_str(if self_close { "/>" } else { ">" });
    out.push_str(&xml[end..]);
    out
}

fn escape_xml_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

fn code_point_char(hex: Option<&str>, fallback: &str) -> String {
    let Some(hex) = hex else {
        return fallback.to_owned();
    };
    let parsed = u32::from_str_radix(hex.trim(), 16).ok();
    parsed
        .and_then(char::from_u32)
        .map(|ch| ch.to_string())
        .unwrap_or_else(|| fallback.to_owned())
}

fn parse_iso_date(iso: &str) -> Option<(i32, u32, u32)> {
    let bytes = iso.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year: i32 = iso[0..4].parse().ok()?;
    let month: u32 = iso[5..7].parse().ok()?;
    let day: u32 = iso[8..10].parse().ok()?;
    if year == 0 || !(1..=12).contains(&month) || day == 0 {
        return None;
    }
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => return None,
    };
    (day <= max_day).then_some((year, month, day))
}

fn format_sdt_date(year: i32, month: u32, day: u32, pattern: Option<&str>) -> String {
    const LONG_MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    const SHORT_MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let fmt = pattern
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("M/d/yyyy");
    let mut out = String::with_capacity(fmt.len() + 8);
    let mut rest = fmt;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("yyyy") {
            out.push_str(&year.to_string());
            rest = after;
        } else if let Some(after) = rest.strip_prefix("yy") {
            let y = year.to_string();
            out.push_str(&y[y.len().saturating_sub(2)..]);
            rest = after;
        } else if let Some(after) = rest.strip_prefix("MMMM") {
            out.push_str(LONG_MONTHS[(month - 1) as usize]);
            rest = after;
        } else if let Some(after) = rest.strip_prefix("MMM") {
            out.push_str(SHORT_MONTHS[(month - 1) as usize]);
            rest = after;
        } else if let Some(after) = rest.strip_prefix("MM") {
            out.push_str(&format!("{month:02}"));
            rest = after;
        } else if let Some(after) = rest.strip_prefix('M') {
            out.push_str(&month.to_string());
            rest = after;
        } else if let Some(after) = rest.strip_prefix("dd") {
            out.push_str(&format!("{day:02}"));
            rest = after;
        } else if let Some(after) = rest.strip_prefix('d') {
            out.push_str(&day.to_string());
            rest = after;
        } else {
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    out
}

fn any_str(value: &Any) -> Option<&str> {
    match value {
        Any::String(s) => Some(s),
        _ => None,
    }
}

fn any_bool(value: &Any) -> Option<bool> {
    match value {
        Any::Bool(b) => Some(*b),
        _ => None,
    }
}

fn any_num(value: &Any) -> Option<f64> {
    match value {
        Any::Number(n) if n.is_finite() => Some(*n),
        Any::BigInt(n) => Some(*n as f64),
        _ => None,
    }
}

fn non_null_string(value: Option<&Any>) -> Option<String> {
    match value? {
        Any::Null | Any::Undefined => None,
        Any::String(s) => Some(s.to_string()),
        Any::Bool(b) => Some(b.to_string()),
        Any::Number(n) => Some(n.to_string()),
        Any::BigInt(n) => Some(n.to_string()),
        _ => None,
    }
}
