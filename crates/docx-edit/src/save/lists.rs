use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use docx_parse::BlockContent;
use docx_parse::numbering::NumberingDefinitions;
use docx_parse::s9::S9PackageWire;

use crate::{CreatedListDefinition, EditingDoc, ListIdentity, ListKind};

const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const NUMBERING_PART: &str = "word/numbering.xml";
const NUMBERING_REL_TYPE: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering";
const NUMBERING_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml";
const CARRIER_PREFIX: &str = "betteroffice-list:";

pub(crate) struct SavedListDef {
    pub(crate) def: CreatedListDefinition,
    pub(crate) num_id: u32,
    pub(crate) abstract_num_id: u32,
}

#[derive(Default)]
pub(crate) struct SavedListPlan {
    pub(crate) defs: Vec<SavedListDef>,
    pub(crate) by_key: BTreeMap<String, u32>,
}

impl SavedListPlan {
    pub(crate) fn is_empty(&self) -> bool {
        self.defs.is_empty()
    }
}

pub(crate) fn plan_created_lists(
    doc: &EditingDoc,
    numbering: &NumberingDefinitions,
) -> SavedListPlan {
    let in_use = doc.list_definition_keys_in_use();
    if in_use.is_empty() {
        return SavedListPlan::default();
    }
    let mut defined: Vec<CreatedListDefinition> = doc
        .created_list_definitions()
        .into_iter()
        .filter(|def| in_use.contains(&def.key))
        .collect();
    if defined.is_empty() {
        return SavedListPlan::default();
    }
    defined.sort_by(|a, b| a.key.cmp(&b.key));

    let base_num_id = numbering
        .nums
        .iter()
        .map(|n| n.num_id as u32)
        .max()
        .unwrap_or(0)
        + 1;
    let base_abstract_id = numbering
        .abstract_nums
        .iter()
        .map(|a| a.abstract_num_id as u32)
        .max()
        .map_or(0, |m| m + 1);

    let mut plan = SavedListPlan::default();
    for (offset, def) in defined.into_iter().enumerate() {
        let num_id = base_num_id + offset as u32;
        let abstract_num_id = base_abstract_id + offset as u32;
        plan.by_key.insert(def.key.clone(), num_id);
        plan.defs.push(SavedListDef {
            def,
            num_id,
            abstract_num_id,
        });
    }
    plan
}

pub(crate) fn apply_created_list_ids(
    doc: &EditingDoc,
    package: &mut S9PackageWire,
    plan: &SavedListPlan,
) {
    if plan.is_empty() {
        return;
    }
    apply_story(doc, "body", &mut package.document.content, plan);
    for (id, header) in package
        .header_entries
        .iter_mut()
        .chain(&mut package.footer_entries)
        .flatten()
    {
        apply_story(doc, &format!("hf:{id}"), &mut header.content, plan);
    }
    for (prefix, notes) in [
        ("fn", &mut package.footnotes),
        ("en", &mut package.endnotes),
    ] {
        for note in notes.iter_mut().flatten() {
            apply_story(
                doc,
                &format!("{prefix}:{}", note.id),
                &mut note.content,
                plan,
            );
        }
    }
}

fn apply_story(
    doc: &EditingDoc,
    story_id: &str,
    blocks: &mut [BlockContent],
    plan: &SavedListPlan,
) {
    let Ok(segments) = doc.story_segments(story_id) else {
        return;
    };
    let pilcrow_keys: Vec<Option<u32>> = segments
        .into_iter()
        .filter_map(|segment| match segment.content {
            crate::SegmentContent::Pilcrow(props) => {
                let num_id = match crate::resolve_list_identity(&props.values) {
                    Some(ListIdentity::Created { key, .. }) => plan.by_key.get(&key).copied(),
                    _ => None,
                };
                Some(num_id)
            }
            _ => None,
        })
        .collect();
    let mut p_idx = 0usize;
    for block in blocks.iter_mut() {
        if let BlockContent::Paragraph(paragraph) = block {
            if let Some(Some(num_id)) = pilcrow_keys.get(p_idx) {
                let p = Arc::make_mut(paragraph);
                if let Some(fmt) = p.formatting.as_mut()
                    && let Some(num) = fmt.num_pr.as_mut()
                {
                    num.num_id = Some(*num_id as f64);
                }
            }
            p_idx += 1;
        }
    }
}

pub(crate) fn write_list_definition_parts(
    parts: &mut BTreeMap<String, Vec<u8>>,
    plan: &SavedListPlan,
) -> Result<bool, String> {
    if plan.is_empty() {
        return Ok(false);
    }
    let mut abstract_xml = String::new();
    let mut num_xml = String::new();
    for entry in &plan.defs {
        abstract_xml.push_str(&format_abstract_num(entry));
        num_xml.push_str(&format!(
            r#"<w:num w:numId="{}"><w:abstractNumId w:val="{}"/></w:num>"#,
            entry.num_id, entry.abstract_num_id
        ));
    }

    if let Some(existing) = parts.get(NUMBERING_PART) {
        let xml = String::from_utf8(existing.clone())
            .map_err(|_| "word/numbering.xml is not valid UTF-8".to_owned())?;
        let close = xml
            .rfind("</w:numbering>")
            .ok_or_else(|| "word/numbering.xml is missing </w:numbering>".to_owned())?;
        let abstract_pos = xml
            .find("<w:num ")
            .or_else(|| xml.find("<w:num>"))
            .unwrap_or(close);
        let mut next = String::with_capacity(xml.len() + abstract_xml.len() + num_xml.len());
        next.push_str(&xml[..abstract_pos]);
        next.push_str(&abstract_xml);
        next.push_str(&xml[abstract_pos..close]);
        next.push_str(&num_xml);
        next.push_str(&xml[close..]);
        parts.insert(NUMBERING_PART.to_owned(), next.into_bytes());
    } else {
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:numbering xmlns:w=\"{W_NS}\">{abstract_xml}{num_xml}</w:numbering>"
        );
        parts.insert(NUMBERING_PART.to_owned(), xml.into_bytes());
        ensure_numbering_content_type(parts)?;
        ensure_numbering_relationship(parts)?;
    }
    Ok(true)
}

fn format_abstract_num(entry: &SavedListDef) -> String {
    let mut out = format!(
        r#"<w:abstractNum w:abstractNumId="{}"><w:multiLevelType w:val="hybridMultilevel"/><w:name w:val="{CARRIER_PREFIX}{}"/>"#,
        entry.abstract_num_id,
        escape_attr(&entry.def.key),
    );
    let formats = entry.def.level_formats();
    for (level, text) in entry.def.level_texts.iter().enumerate() {
        let fmt = formats.get(level).map(String::as_str).unwrap_or("bullet");
        let left = (level as u32 + 1) * 720;
        let font = match (entry.def.kind, text.as_str()) {
            (ListKind::Bullet, "\u{f0b7}") => Some("Symbol"),
            (ListKind::Bullet, "o") => Some("Courier New"),
            (ListKind::Bullet, "\u{f0a7}") => Some("Wingdings"),
            _ => None,
        };
        let rpr = font.map_or_else(String::new, |f| {
            format!(r#"<w:rPr><w:rFonts w:ascii="{f}" w:hAnsi="{f}" w:hint="default"/></w:rPr>"#)
        });
        out.push_str(&format!(
            r#"<w:lvl w:ilvl="{level}"><w:start w:val="1"/><w:numFmt w:val="{fmt}"/><w:lvlText w:val="{}"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="{left}" w:hanging="360"/></w:pPr>{rpr}</w:lvl>"#,
            escape_attr(text),
        ));
    }
    out.push_str("</w:abstractNum>");
    out
}

fn ensure_numbering_content_type(parts: &mut BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    let Some(bytes) = parts.get("[Content_Types].xml") else {
        return Ok(());
    };
    let xml = String::from_utf8(bytes.clone())
        .map_err(|_| "[Content_Types].xml is not valid UTF-8".to_owned())?;
    if xml.contains("/word/numbering.xml") {
        return Ok(());
    }
    let Some(close) = xml.rfind("</Types>") else {
        return Ok(());
    };
    let mut next = String::with_capacity(xml.len() + 140);
    next.push_str(&xml[..close]);
    next.push_str(&format!(
        r#"<Override PartName="/word/numbering.xml" ContentType="{NUMBERING_CONTENT_TYPE}"/>"#
    ));
    next.push_str(&xml[close..]);
    parts.insert("[Content_Types].xml".to_owned(), next.into_bytes());
    Ok(())
}

fn ensure_numbering_relationship(parts: &mut BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    let rels_path = "word/_rels/document.xml.rels";
    let Some(bytes) = parts.get(rels_path) else {
        return Ok(());
    };
    let xml =
        String::from_utf8(bytes.clone()).map_err(|_| format!("{rels_path} is not valid UTF-8"))?;
    if xml.contains(NUMBERING_REL_TYPE) {
        return Ok(());
    }
    let Some(close) = xml.rfind("</Relationships>") else {
        return Ok(());
    };
    let mut used = BTreeSet::new();
    let mut rest = xml.as_str();
    while let Some(pos) = rest.find("Id=\"rId") {
        let after = &rest[pos + 7..];
        if let Some(end) = after.find('"')
            && let Ok(n) = after[..end].parse::<u32>()
        {
            used.insert(n);
        }
        rest = after;
    }
    let next_id = used.iter().copied().max().unwrap_or(0) + 1;
    let mut next = String::with_capacity(xml.len() + 160);
    next.push_str(&xml[..close]);
    next.push_str(&format!(
        r#"<Relationship Id="rId{next_id}" Type="{NUMBERING_REL_TYPE}" Target="numbering.xml"/>"#
    ));
    next.push_str(&xml[close..]);
    parts.insert(rels_path.to_owned(), next.into_bytes());
    Ok(())
}

fn escape_attr(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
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
