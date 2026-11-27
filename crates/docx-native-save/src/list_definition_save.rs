//! Port of `packages/docx/src/yrs/listDefinitionSave.ts`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use indexmap::{IndexMap, IndexSet};

use crate::header_footer_alias_projection::{header_footer_alias_of, mark_header_footer_alias};
use crate::js::{self, Js, Result, SaveError};
use crate::session::Session;
use crate::throw;

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const RELATIONSHIPS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const NUMBERING_RELATIONSHIP: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering";
const NUMBERING_CONTENT_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml";
const XML_DECLARATION: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
const CARRIER: &str = "betteroffice-list:";
const LEVELS: usize = 9;
const CREATED_LIST: &str = "createdList";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ListDefinitionIds {
    pub num_id: i64,
    pub abstract_num_id: i64,
}

#[derive(Clone, Debug)]
pub(crate) struct CreatedListDefinition {
    pub key: String,
    pub kind: String,
    pub level_formats: Vec<String>,
    pub level_texts: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct SavedListDefinition {
    pub key: String,
    pub kind: String,
    pub level_formats: Vec<String>,
    pub level_texts: Vec<String>,
    pub num_id: i64,
    pub abstract_num_id: i64,
}

#[derive(Clone, Debug, Default)]
struct NumberingIds {
    num_ids: HashSet<i64>,
    abstract_num_ids: HashSet<i64>,
}

thread_local! {
    static ASSIGNED: RefCell<HashMap<usize, HashMap<String, ListDefinitionIds>>> = RefCell::new(HashMap::new());
    static OPENED_IDS: RefCell<HashMap<usize, NumberingIds>> = RefCell::new(HashMap::new());
}

fn session_key(session: &Session) -> usize {
    session.core as *const _ as usize
}

pub(crate) fn parse_created_list_definitions(val: &Js) -> Vec<CreatedListDefinition> {
    let mut out = Vec::new();
    for item in val.items() {
        let Some(key) = item.get("key").as_str().map(str::to_owned) else {
            continue;
        };
        let kind = item.get("kind").str_or_empty().to_owned();
        let level_formats = item
            .get("levelFormats")
            .items()
            .into_iter()
            .map(|v| v.str_or_empty().to_owned())
            .collect();
        let level_texts = item
            .get("levelTexts")
            .items()
            .into_iter()
            .map(|v| v.str_or_empty().to_owned())
            .collect();
        out.push(CreatedListDefinition {
            key,
            kind,
            level_formats,
            level_texts,
        });
    }
    out
}

fn bullet_font(value: &str) -> Option<&'static str> {
    match value {
        "\u{f0b7}" => Some("Symbol"),
        "o" => Some("Courier New"),
        "\u{f0a7}" => Some("Wingdings"),
        _ => None,
    }
}

fn engine_number(value: &Js) -> Option<f64> {
    match value {
        Js::Num(n) => Some(*n),
        Js::Str(s) => s.parse::<f64>().ok().filter(|_| {
            // Rust f64::from_str matches ENGINE_NUMBER (no whitespace, inf/infinity/nan/float).
            !s.is_empty() && !s.bytes().any(|b| b.is_ascii_whitespace())
        }),
        _ => None,
    }
}

pub(crate) fn created_list_key(properties: &Js) -> Option<String> {
    let num_pr = properties.get("numPr");
    let list_def = properties.get("listDef");
    if !num_pr.is_obj() || !list_def.is_obj() {
        return None;
    }
    let num_id = engine_number(&num_pr.get("numId"))?;
    if num_id == 0.0 {
        return None;
    }
    let recorded = engine_number(&list_def.get("numId"));
    if let Some(key) = list_def.get("key").as_str()
        && recorded == Some(num_id)
    {
        Some(key.to_owned())
    } else {
        None
    }
}

fn mark_earlier_created_list(change: &Js) -> Js {
    if !change.is_obj() {
        return change.clone();
    }
    let previous = change.get("previousFormatting");
    if !previous.is_obj() || !previous.get("numPr").is_obj() {
        return change.clone();
    }
    let Some(key) = created_list_key(&previous) else {
        return change.clone();
    };
    let next_num_pr = previous.get("numPr").spread();
    next_num_pr.set(CREATED_LIST, key);
    let next_prev = previous.spread();
    next_prev.set("numPr", next_num_pr);
    let next_change = change.spread();
    next_change.set("previousFormatting", next_prev);
    next_change
}

pub(crate) fn mark_created_list_paragraph(paragraph: &Js, properties: &Js) -> Js {
    let key = created_list_key(properties);
    let num_pr = paragraph.path(&["formatting", "numPr"]);
    let changes = paragraph.get("propertyChanges");
    let marked = if changes.is_arr() {
        let orig_items = changes.items();
        let next_items: Vec<Js> = orig_items.iter().map(mark_earlier_created_list).collect();
        if next_items
            .iter()
            .zip(orig_items.iter())
            .any(|(a, b)| !a.strict_eq(b))
        {
            let p = paragraph.spread();
            p.set("propertyChanges", Js::new_arr(next_items));
            p
        } else {
            paragraph.clone()
        }
    } else {
        paragraph.clone()
    };
    let Some(key) = key else {
        return marked;
    };
    if num_pr.is_undefined() {
        return marked;
    }
    let marked_num_pr = num_pr.spread();
    marked_num_pr.set(CREATED_LIST, key);
    let next_formatting = marked.get("formatting").spread();
    next_formatting.set("numPr", marked_num_pr);
    let out = marked.spread();
    out.set("formatting", next_formatting);
    out
}

pub(crate) fn with_created_list_ids(value: &Js, num_ids: &HashMap<String, i64>) -> Result<Js> {
    let mut done: HashMap<usize, Js> = HashMap::new();
    fn visit(
        node: &Js,
        num_ids: &HashMap<String, i64>,
        done: &mut HashMap<usize, Js>,
    ) -> Result<Js> {
        let Some(ptr) = node.ptr() else {
            return Ok(node.clone());
        };
        if let Some(prev) = done.get(&ptr) {
            return Ok(prev.clone());
        }
        done.insert(ptr, node.clone());
        let mut result = node.clone();
        match node {
            Js::Map(_) => {
                let entries = node.map_entries();
                let mut next = Vec::with_capacity(entries.len());
                let mut changed = false;
                for (k, v) in entries {
                    let nv = visit(&v, num_ids, done)?;
                    if !nv.strict_eq(&v) {
                        changed = true;
                    }
                    next.push((k, nv));
                }
                if changed {
                    let m = Js::new_map();
                    for (k, v) in next {
                        m.map_set(&k, v);
                    }
                    result = m;
                }
            }
            Js::Arr(_) => {
                let items = node.items();
                let mut next = Vec::with_capacity(items.len());
                let mut changed = false;
                for item in items {
                    let ni = visit(&item, num_ids, done)?;
                    if !ni.strict_eq(&item) {
                        changed = true;
                    }
                    next.push(ni);
                }
                if changed {
                    result = Js::new_arr(next);
                }
            }
            Js::Obj(_) => {
                if let Some(key) = node.get(CREATED_LIST).as_str() {
                    let unmarked = Js::new_obj();
                    for (name, entry) in node.entries() {
                        if name != CREATED_LIST {
                            unmarked.set(&name, entry);
                        }
                    }
                    if let Some(&num_id) = num_ids.get(key) {
                        unmarked.set("numId", num_id as f64);
                    }
                    result = unmarked;
                } else {
                    let entries = node.entries();
                    let mut next = Vec::with_capacity(entries.len());
                    let mut changed = false;
                    for (name, entry) in entries {
                        let ne = visit(&entry, num_ids, done)?;
                        if !ne.strict_eq(&entry) {
                            changed = true;
                        }
                        next.push((name, ne));
                    }
                    if changed {
                        let copy = Js::new_obj();
                        for (name, entry) in next {
                            copy.set(&name, entry);
                        }
                        if let Some(alias) = header_footer_alias_of(node)? {
                            mark_header_footer_alias(&copy, &alias)?;
                        }
                        result = copy;
                    }
                }
            }
            _ => {}
        }
        done.insert(ptr, result.clone());
        Ok(result)
    }
    visit(value, num_ids, &mut done)
}

pub(crate) fn created_list_references(value: &Js) -> (IndexSet<String>, IndexSet<i64>) {
    let mut keys = IndexSet::new();
    let mut num_ids = IndexSet::new();
    let mut seen: HashSet<usize> = HashSet::new();
    fn visit(
        node: &Js,
        keys: &mut IndexSet<String>,
        num_ids: &mut IndexSet<i64>,
        seen: &mut HashSet<usize>,
    ) {
        let Some(ptr) = node.ptr() else { return };
        if !seen.insert(ptr) {
            return;
        }
        match node {
            Js::Map(_) => {
                for (_, entry) in node.map_entries() {
                    visit(&entry, keys, num_ids, seen);
                }
            }
            Js::Arr(_) => {
                for item in node.items() {
                    visit(&item, keys, num_ids, seen);
                }
            }
            Js::Obj(_) => {
                if let Some(key) = node.get(CREATED_LIST).as_str() {
                    keys.insert(key.to_owned());
                    return;
                }
                for (name, entry) in node.entries() {
                    if name == "numPr"
                        && entry.is_obj()
                        && !entry.get(CREATED_LIST).is_str()
                        && let Some(num_id) = engine_number(&entry.get("numId"))
                        && num_id.is_finite()
                    {
                        num_ids.insert(num_id as i64);
                    }
                    visit(&entry, keys, num_ids, seen);
                }
            }
            _ => {}
        }
    }
    visit(value, &mut keys, &mut num_ids, &mut seen);
    (keys, num_ids)
}

fn saved_list_definition_ids(
    source_num_ids: &[i64],
    source_abstract_num_ids: &[i64],
    keys: &[String],
    previous: &HashMap<String, ListDefinitionIds>,
) -> HashMap<String, ListDefinitionIds> {
    let mut num_id = source_num_ids
        .iter()
        .copied()
        .chain(previous.values().map(|ids| ids.num_id))
        .fold(0i64, i64::max)
        + 1;
    let mut abstract_num_id = source_abstract_num_ids
        .iter()
        .copied()
        .chain(previous.values().map(|ids| ids.abstract_num_id))
        .fold(-1i64, i64::max)
        + 1;
    let mut sorted_keys: Vec<String> = keys
        .iter()
        .cloned()
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    sorted_keys.sort_by(|a, b| js::cmp16(a, b));
    let mut ids = HashMap::new();
    for key in sorted_keys {
        if let Some(&saved) = previous.get(&key) {
            ids.insert(key, saved);
            continue;
        }
        ids.insert(
            key,
            ListDefinitionIds {
                num_id,
                abstract_num_id,
            },
        );
        num_id += 1;
        abstract_num_id += 1;
    }
    ids
}

fn escape_xml(value: &str) -> String {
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

fn unescape_xml(value: &str) -> String {
    if !value.contains('&') {
        return value.to_owned();
    }
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';') {
            let entity = &after[..semi];
            let lower = entity.to_ascii_lowercase();
            let decoded = if let Some(hex) = lower.strip_prefix("#x") {
                u32::from_str_radix(hex, 16)
                    .ok()
                    .filter(|&c| c <= 0x10ffff)
                    .and_then(char::from_u32)
            } else if let Some(dec) = lower.strip_prefix('#') {
                dec.parse::<u32>()
                    .ok()
                    .filter(|&c| c <= 0x10ffff)
                    .and_then(char::from_u32)
            } else {
                match lower.as_str() {
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "amp" => Some('&'),
                    _ => None,
                }
            };
            if let Some(c) = decoded {
                out.push(c);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn xml_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        let code = ch as u32;
        if code == 0x9
            || code == 0xa
            || code == 0xd
            || (0x20..=0xfffd).contains(&code)
            || code > 0xffff
        {
            out.push(ch);
        }
    }
    out
}

fn attribute_value(value: &str) -> String {
    escape_xml(&xml_text(value))
}

fn mask_comments_and_cdata(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut pos = 0;
    while pos < xml.len() {
        let rest = &xml[pos..];
        let next_comment = rest.find("<!--");
        let next_cdata = rest.find("<![CDATA[");
        let (rel, end_marker) = match (next_comment, next_cdata) {
            (Some(c), Some(d)) if c < d => (c, "-->"),
            (Some(c), None) => (c, "-->"),
            (_, Some(d)) => (d, "]]>"),
            (None, None) => {
                out.push_str(rest);
                break;
            }
        };
        out.push_str(&rest[..rel]);
        let start = pos + rel;
        let open_len = if end_marker == "-->" { 4 } else { 9 };
        if let Some(end_rel) = xml[start + open_len..].find(end_marker) {
            let total_len = open_len + end_rel + end_marker.len();
            // Keep exact byte length (ASCII spaces) for byte-offset slicing.
            for _ in 0..total_len {
                out.push(' ');
            }
            pos = start + total_len;
        } else {
            out.push_str(&xml[start..]);
            break;
        }
    }
    out
}

#[derive(Clone, Debug)]
struct ElementSpan {
    name: String,
    prefix: String,
    local: String,
    namespace: Option<String>,
    bindings: IndexMap<String, String>,
    start: String,
    index: usize,
    body_start: usize,
    body_end: usize,
    end: usize,
    self_closing: bool,
    closed: bool,
}

fn is_name_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')
}

fn is_attr_name_char(b: u8) -> bool {
    is_name_char(b) || b == b':'
}

fn parse_tag_at(s: &str, start: usize) -> Option<(bool, &str, &str, bool, usize)> {
    let bytes = s.as_bytes();
    if bytes.get(start) != Some(&b'<') {
        return None;
    }
    let mut i = start + 1;
    let closing = if bytes.get(i) == Some(&b'/') {
        i += 1;
        true
    } else {
        false
    };
    let name_start = i;
    while i < bytes.len() && is_name_char(bytes[i]) {
        i += 1;
    }
    if i == name_start {
        return None;
    }
    if bytes.get(i) == Some(&b':') {
        i += 1;
        let local_start = i;
        while i < bytes.len() && is_name_char(bytes[i]) {
            i += 1;
        }
        if i == local_start {
            return None;
        }
    }
    let name = &s[name_start..i];
    let attrs_start = i;
    loop {
        let ws_start = i;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        if bytes[i] == b'>' {
            return Some((closing, name, &s[attrs_start..ws_start], false, i + 1));
        }
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'>') {
            return Some((closing, name, &s[attrs_start..ws_start], true, i + 2));
        }
        if i == ws_start {
            return None;
        }
        let attr_start = i;
        while i < bytes.len() && is_attr_name_char(bytes[i]) {
            i += 1;
        }
        if i == attr_start {
            return None;
        }
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) != Some(&b'=') {
            return None;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let quote = *bytes.get(i)?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        i += 1;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        i += 1;
    }
}

fn parse_attrs(attrs: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let bytes = attrs.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len() && is_attr_name_char(bytes[i]) {
            i += 1;
        }
        if i == name_start {
            break;
        }
        let name = &attrs[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) != Some(&b'=') {
            break;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let Some(&quote) = bytes.get(i) else { break };
        if quote != b'"' && quote != b'\'' {
            break;
        }
        i += 1;
        let val_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        let val = &attrs[val_start..i];
        if i < bytes.len() {
            i += 1;
        }
        out.push((name.to_owned(), unescape_xml(val)));
    }
    out
}

fn root_and_children(masked: &str) -> Option<(ElementSpan, Vec<ElementSpan>)> {
    let mut stack: Vec<ElementSpan> = Vec::new();
    let mut children: Vec<ElementSpan> = Vec::new();
    let mut root: Option<ElementSpan> = None;
    let mut pos = 0;
    while let Some(rel) = masked[pos..].find('<') {
        let index = pos + rel;
        let Some((closing, name, attributes, self_closing, next_pos)) = parse_tag_at(masked, index)
        else {
            pos = index + 1;
            continue;
        };
        pos = next_pos;
        if closing {
            let Some(mut open) = stack.pop() else { break };
            open.body_end = index;
            open.end = next_pos;
            open.closed = true;
            if stack.is_empty() {
                root = Some(open);
                break;
            } else if stack.len() == 1 {
                children.push(open);
            }
            continue;
        }
        let mut bindings = stack.last().map(|s| s.bindings.clone()).unwrap_or_default();
        for (aname, aval) in parse_attrs(attributes) {
            if aname == "xmlns" {
                bindings.insert(String::new(), aval);
            } else if let Some(prefix) = aname.strip_prefix("xmlns:") {
                bindings.insert(prefix.to_owned(), aval);
            }
        }
        let (prefix, local) = match name.find(':') {
            Some(c) => (&name[..c], &name[c + 1..]),
            None => ("", name),
        };
        let namespace = bindings.get(prefix).cloned();
        let span = ElementSpan {
            name: name.to_owned(),
            prefix: prefix.to_owned(),
            local: local.to_owned(),
            namespace,
            bindings,
            start: masked[index..next_pos].to_owned(),
            index,
            body_start: next_pos,
            body_end: next_pos,
            end: next_pos,
            self_closing,
            closed: self_closing,
        };
        if self_closing {
            if stack.is_empty() {
                root = Some(span);
                break;
            } else if stack.len() == 1 {
                children.push(span);
            }
            continue;
        }
        if stack.is_empty() {
            root = Some(span.clone());
        }
        stack.push(span);
    }
    // If root wasn't closed, still return the unclosed root as TS does.
    if let Some(first) = stack.into_iter().next()
        && root.as_ref().is_none_or(|r| !r.closed)
    {
        root = Some(first);
    }
    root.map(|r| (r, children))
}

fn attribute_of(start_tag: &str, name: &str) -> Option<String> {
    let (_, _, attrs, _, _) = parse_tag_at(start_tag, 0)?;
    for (aname, aval) in parse_attrs(attrs) {
        let local = match aname.find(':') {
            Some(c) => &aname[c + 1..],
            None => aname.as_str(),
        };
        if local == name {
            return Some(aval);
        }
    }
    None
}

fn number_attribute(start_tag: &str, name: &str) -> Option<i64> {
    let val = attribute_of(start_tag, name)?;
    if !val.is_empty() && val.bytes().all(|b| b.is_ascii_digit()) {
        val.parse::<i64>().ok()
    } else {
        None
    }
}

fn find_first_start_tag<'a>(xml: &'a str, local_name: &str) -> Option<&'a str> {
    let mut pos = 0;
    while let Some(rel) = xml[pos..].find('<') {
        let index = pos + rel;
        if let Some((closing, name, _, _, next_pos)) = parse_tag_at(xml, index) {
            if !closing {
                let local = match name.find(':') {
                    Some(c) => &name[c + 1..],
                    None => name,
                };
                if local == local_name {
                    return Some(&xml[index..next_pos]);
                }
            }
            pos = next_pos;
        } else {
            pos = index + 1;
        }
    }
    None
}

fn child_value(xml: &str, name: &str) -> Option<String> {
    let start = find_first_start_tag(xml, name)?;
    attribute_of(start, "val")
}

#[derive(Clone, Debug, Default)]
struct CarrierLevel {
    format: Option<String>,
    text: Option<String>,
}

fn levels_of(body: &str) -> Vec<Option<CarrierLevel>> {
    let mut levels: Vec<Option<CarrierLevel>> = Vec::new();
    let mut pos = 0;
    while let Some(rel) = body[pos..].find('<') {
        let index = pos + rel;
        if let Some((closing, name, _, self_closing, next_pos)) = parse_tag_at(body, index) {
            let local = match name.find(':') {
                Some(c) => &name[c + 1..],
                None => name,
            };
            if !closing && !self_closing && local == "lvl" {
                let start_tag = &body[index..next_pos];
                // Find matching </...lvl>
                let mut search = next_pos;
                let mut end_body = None;
                let mut after_close = next_pos;
                while let Some(crel) = body[search..].find("</") {
                    let cidx = search + crel;
                    if let Some((c_closing, cname, _, _, cnext)) = parse_tag_at(body, cidx) {
                        let clocal = match cname.find(':') {
                            Some(c) => &cname[c + 1..],
                            None => cname,
                        };
                        if c_closing && clocal == "lvl" {
                            end_body = Some(&body[next_pos..cidx]);
                            after_close = cnext;
                            break;
                        }
                    }
                    search = cidx + 2;
                }
                if let Some(lvl_body) = end_body {
                    if let Some(ilvl) = number_attribute(start_tag, "ilvl")
                        && ilvl >= 0
                        && (ilvl as usize) < LEVELS
                    {
                        let idx = ilvl as usize;
                        if levels.len() <= idx {
                            levels.resize(idx + 1, None);
                        }
                        levels[idx] = Some(CarrierLevel {
                            format: child_value(lvl_body, "numFmt"),
                            text: child_value(lvl_body, "lvlText"),
                        });
                    }
                    pos = after_close;
                    continue;
                }
            }
            pos = next_pos;
        } else {
            pos = index + 1;
        }
    }
    levels
}

fn loose_ids(xml: &str, name: &str) -> Vec<i64> {
    let mut out = Vec::new();
    let bytes = xml.as_bytes();
    let mut pos = 0;
    while let Some(rel) = xml[pos..].find(name) {
        let start = pos + rel;
        pos = start + name.len();
        if start > 0 && !bytes[start - 1].is_ascii_whitespace() && bytes[start - 1] != b':' {
            continue;
        }
        let mut i = start + name.len();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) != Some(&b'=') {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if !matches!(bytes.get(i), Some(b'"' | b'\'')) {
            continue;
        }
        i += 1;
        let digits_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == digits_start || !matches!(bytes.get(i), Some(b'"' | b'\'')) {
            continue;
        }
        if let Ok(n) = xml[digits_start..i].parse::<i64>() {
            out.push(n);
        }
        pos = i + 1;
    }
    out
}

fn referenced_num_ids(xml: &str) -> Vec<i64> {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(rel) = xml[pos..].find('<') {
        let index = pos + rel;
        if let Some((closing, name, _, _, next_pos)) = parse_tag_at(xml, index) {
            if !closing {
                let local = match name.find(':') {
                    Some(c) => &name[c + 1..],
                    None => name,
                };
                if local == "numId"
                    && let Some(val) = number_attribute(&xml[index..next_pos], "val")
                {
                    out.push(val);
                }
            }
            pos = next_pos;
        } else {
            pos = index + 1;
        }
    }
    out
}

#[derive(Clone, Debug)]
struct CarrierInfo {
    key: String,
    abstract_num_id: i64,
    levels: Vec<Option<CarrierLevel>>,
    element: ElementSpan,
}

#[derive(Clone, Debug)]
struct NumListInfo {
    num_id: i64,
    abstract_num_id: Option<i64>,
    element: ElementSpan,
}

struct NumberingScan {
    root: Option<ElementSpan>,
    abstract_nums: Vec<ElementSpan>,
    nums: Vec<ElementSpan>,
    cleanup: Option<ElementSpan>,
    carriers: Vec<CarrierInfo>,
    pointers: HashMap<i64, i64>,
    lists: Vec<NumListInfo>,
    num_ids: Vec<i64>,
    abstract_num_ids: Vec<i64>,
}

fn scan_numbering(xml: &str) -> NumberingScan {
    let masked = mask_comments_and_cdata(xml);
    let tree = root_and_children(&masked);
    let (root, children) = match tree {
        Some((r, ch)) if r.local == "numbering" => {
            let rns = r.namespace.clone();
            let filtered = ch
                .into_iter()
                .filter(|c| c.namespace == rns)
                .collect::<Vec<_>>();
            (Some(r), filtered)
        }
        _ => (None, Vec::new()),
    };
    let abstract_nums: Vec<ElementSpan> = children
        .iter()
        .filter(|c| c.local == "abstractNum")
        .cloned()
        .collect();
    let nums: Vec<ElementSpan> = children
        .iter()
        .filter(|c| c.local == "num")
        .cloned()
        .collect();
    let cleanup = children
        .iter()
        .find(|c| c.local == "numIdMacAtCleanup")
        .cloned();

    let mut carriers = Vec::new();
    let mut abstract_num_ids = loose_ids(xml, "abstractNumId");
    for element in &abstract_nums {
        let Some(id) = number_attribute(&element.start, "abstractNumId") else {
            continue;
        };
        abstract_num_ids.push(id);
        let body = &masked[element.body_start..element.body_end];
        if let Some(value) = child_value(body, "name")
            && let Some(key) = value.strip_prefix(CARRIER)
        {
            carriers.push(CarrierInfo {
                key: key.to_owned(),
                abstract_num_id: id,
                levels: levels_of(body),
                element: element.clone(),
            });
        }
    }

    let mut pointers = HashMap::new();
    let mut lists = Vec::new();
    let mut num_ids = loose_ids(xml, "numId");
    for element in &nums {
        let Some(id) = number_attribute(&element.start, "numId") else {
            continue;
        };
        num_ids.push(id);
        let body = &masked[element.body_start..element.body_end];
        let pointer = child_value(body, "abstractNumId");
        let abstract_num_id = pointer.as_deref().and_then(|p| {
            if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) {
                p.parse::<i64>().ok()
            } else {
                None
            }
        });
        lists.push(NumListInfo {
            num_id: id,
            abstract_num_id,
            element: element.clone(),
        });
        if let Some(aid) = abstract_num_id {
            abstract_num_ids.push(aid);
            pointers.entry(aid).or_insert(id);
        }
    }

    NumberingScan {
        root,
        abstract_nums,
        nums,
        cleanup,
        carriers,
        pointers,
        lists,
        num_ids,
        abstract_num_ids,
    }
}

struct NumberingSpelling {
    element: String,
    attribute: String,
    declaration: String,
}

fn numbering_spelling(scan: &NumberingScan) -> NumberingSpelling {
    let root = scan.root.as_ref().unwrap();
    let namespace = root.namespace.as_deref().unwrap_or(W);
    let element = if root.namespace.is_none() {
        "w:".to_owned()
    } else if root.prefix.is_empty() {
        String::new()
    } else {
        format!("{}:", root.prefix)
    };
    let declaration = if root.namespace.is_none() {
        format!(" xmlns:w=\"{W}\"")
    } else {
        String::new()
    };
    let sample = scan.abstract_nums.first().or_else(|| scan.nums.first());
    if let Some(sample) = sample
        && let Some((_, _, attrs, _, _)) = parse_tag_at(&sample.start, 0)
    {
        for (aname, _) in parse_attrs(attrs) {
            let (aprefix, alocal) = match aname.find(':') {
                Some(c) => (Some(&aname[..c]), &aname[c + 1..]),
                None => (None, aname.as_str()),
            };
            if alocal == "abstractNumId" || alocal == "numId" {
                if aprefix.is_none() {
                    return NumberingSpelling {
                        element,
                        attribute: String::new(),
                        declaration,
                    };
                }
                break;
            }
        }
    }
    if !element.is_empty() {
        return NumberingSpelling {
            attribute: element.clone(),
            element,
            declaration,
        };
    }
    let bound = root
        .bindings
        .iter()
        .find(|(p, uri)| !p.is_empty() && uri.as_str() == namespace)
        .map(|(p, _)| p.clone());
    match bound {
        None => NumberingSpelling {
            element,
            attribute: "w:".to_owned(),
            declaration: format!(" xmlns:w=\"{namespace}\""),
        },
        Some(p) => NumberingSpelling {
            element,
            attribute: format!("{p}:"),
            declaration,
        },
    }
}

fn carriers_of<'a>(
    scan: &'a NumberingScan,
    definition: &CreatedListDefinition,
) -> Vec<&'a CarrierInfo> {
    let written: Vec<(String, String)> = definition
        .level_texts
        .iter()
        .take(LEVELS)
        .enumerate()
        .map(|(level, text)| {
            let fmt = definition
                .level_formats
                .get(level)
                .map(String::as_str)
                .unwrap_or("decimal");
            (xml_text(fmt), xml_text(text))
        })
        .collect();
    scan.carriers
        .iter()
        .filter(|carrier| {
            carrier.key == definition.key
                && carrier.levels.len() == written.len()
                && written.iter().enumerate().all(|(idx, (fmt, txt))| {
                    carrier
                        .levels
                        .get(idx)
                        .and_then(|l| l.as_ref())
                        .is_some_and(|l| {
                            l.format.as_deref() == Some(fmt.as_str())
                                && l.text.as_deref() == Some(txt.as_str())
                        })
                })
        })
        .collect()
}

pub(crate) fn resolved_relationship_target(owner: &str, target: &str) -> Result<String> {
    let refused = || {
        SaveError::relationship_target(format!(
            "The relationship target \"{target}\" of {owner} is not a path inside the package"
        ))
    };
    if target.contains('\0')
        || (target.as_bytes().first().is_some_and(|&b| b < 0x80)
            && target.as_bytes().get(1) == Some(&b':'))
    {
        return Err(refused());
    }
    let normalized_owner = owner.replace('\\', "/");
    let normalized_target = target.replace('\\', "/");
    let directory = match normalized_owner.rfind('/') {
        Some(i) => &normalized_owner[..i],
        None => "",
    };
    let base = if directory == "_rels" {
        ""
    } else if let Some(stripped) = directory.strip_suffix("/_rels") {
        stripped
    } else {
        directory
    };
    let mut segments: Vec<&str> = if normalized_target.starts_with('/') {
        Vec::new()
    } else {
        base.split('/')
            .filter(|s| !s.is_empty() && *s != ".")
            .collect()
    };
    for segment in normalized_target.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        let lower = segment.to_ascii_lowercase();
        if matches!(lower.as_str(), ".." | "%2e%2e" | "%2e." | ".%2e") {
            if segments.pop().is_none() {
                return Err(refused());
            }
        } else {
            segments.push(segment);
        }
    }
    Ok(segments.join("/"))
}

struct ParsedRel {
    id: String,
    rel_type: String,
    target: String,
    target_mode: Option<String>,
}

fn relationships_in(xml: Option<&str>, path: &str) -> Result<Vec<ParsedRel>> {
    let Some(xml) = xml else {
        return Ok(Vec::new());
    };
    let json =
        docx_parse::parse_relationships_xml_json(xml.as_bytes(), path).map_err(SaveError::new)?;
    let parsed = Js::parse(&json)?;
    let mut out = Vec::new();
    for pair in parsed.get("relationships").items() {
        let entry = pair.at(1);
        out.push(ParsedRel {
            id: entry.get("id").str_or_empty().to_owned(),
            rel_type: entry.get("type").str_or_empty().to_owned(),
            target: entry.get("target").str_or_empty().to_owned(),
            target_mode: entry.get("targetMode").as_str().map(str::to_owned),
        });
    }
    Ok(out)
}

struct NumberingPartLocation {
    folder: String,
    relationships_path: String,
    relationships: Option<String>,
    ids: Vec<String>,
    related: bool,
    path: String,
}

fn decode_part(parts: &IndexMap<String, Rc<Vec<u8>>>, path: &str) -> Option<String> {
    parts
        .get(path)
        .map(|b| String::from_utf8_lossy(b).into_owned())
}

fn numbering_part(parts: &IndexMap<String, Rc<Vec<u8>>>) -> Result<NumberingPartLocation> {
    let root_rels = relationships_in(decode_part(parts, "_rels/.rels").as_deref(), "_rels/.rels")?;
    let main_target = root_rels
        .iter()
        .find(|r| r.rel_type.ends_with("/officeDocument"))
        .map(|r| r.target.as_str());
    let main = match main_target {
        None => "word/document.xml".to_owned(),
        Some(t) => resolved_relationship_target("_rels/.rels", t)?,
    };
    let folder = match main.rfind('/') {
        Some(i) => main[..=i].to_owned(),
        None => String::new(),
    };
    let relationships_path = format!("{folder}_rels/{}.rels", &main[folder.len()..]);
    let relationships = decode_part(parts, &relationships_path);
    let listed = relationships_in(relationships.as_deref(), &relationships_path)?;
    let related = listed.iter().find(|r| {
        r.rel_type.ends_with("/numbering") && r.target_mode.as_deref() != Some("External")
    });
    let path = match related {
        None => format!("{folder}numbering.xml"),
        Some(r) => resolved_relationship_target(&relationships_path, &r.target)?,
    };
    let is_related = related.is_some();
    let ids = listed.into_iter().map(|r| r.id).collect();
    Ok(NumberingPartLocation {
        folder,
        relationships_path,
        relationships,
        ids,
        related: is_related,
        path,
    })
}

fn package_numbering_ids(parts: &IndexMap<String, Rc<Vec<u8>>>) -> Result<NumberingIds> {
    let located = numbering_part(parts)?;
    let xml = decode_part(parts, &located.path).unwrap_or_default();
    let scan = scan_numbering(&xml);
    Ok(NumberingIds {
        num_ids: scan.num_ids.into_iter().collect(),
        abstract_num_ids: scan.abstract_num_ids.into_iter().collect(),
    })
}

fn blanked_out(xml: &str, spans: &[&ElementSpan]) -> String {
    let mut bytes = xml.as_bytes().to_vec();
    for span in spans {
        for b in &mut bytes[span.index..span.end] {
            *b = b' ';
        }
    }
    String::from_utf8(bytes).unwrap_or_else(|_| xml.to_owned())
}

pub(crate) struct PlannedListDefinitions {
    pub definitions: Vec<SavedListDefinition>,
    session_key: usize,
    first_written: Option<NumberingIds>,
}

impl PlannedListDefinitions {
    pub(crate) fn commit(self) {
        let key = self.session_key;
        if let Some(fw) = self.first_written {
            OPENED_IDS.with(|m| {
                m.borrow_mut().entry(key).or_insert(fw);
            });
        }
        ASSIGNED.with(|m| {
            let mut map = m.borrow_mut();
            let entry = map.entry(key).or_default();
            for def in &self.definitions {
                entry.insert(
                    def.key.clone(),
                    ListDefinitionIds {
                        num_id: def.num_id,
                        abstract_num_id: def.abstract_num_id,
                    },
                );
            }
        });
    }
}

pub(crate) fn planned_list_definitions(
    session: &Session,
    definitions: &[CreatedListDefinition],
    parts: &IndexMap<String, Rc<Vec<u8>>>,
    model: &Js,
    referenced: &IndexSet<i64>,
    opened: impl FnOnce() -> Result<Option<IndexMap<String, Rc<Vec<u8>>>>>,
) -> Result<PlannedListDefinitions> {
    let skey = session_key(session);
    if definitions.is_empty() {
        return Ok(PlannedListDefinitions {
            definitions: Vec::new(),
            session_key: skey,
            first_written: None,
        });
    }
    let mut source = OPENED_IDS.with(|m| m.borrow().get(&skey).cloned());
    let mut first_written = None;
    if source.is_none() {
        let opened_parts = opened()?;
        let computed = match &opened_parts {
            Some(op) => package_numbering_ids(op)?,
            None => package_numbering_ids(parts)?,
        };
        if opened_parts.is_none() {
            first_written = Some(computed.clone());
        } else {
            OPENED_IDS.with(|m| {
                m.borrow_mut().insert(skey, computed.clone());
            });
        }
        source = Some(computed);
    }
    let source = source.unwrap();
    let located = numbering_part(parts)?;
    let xml = decode_part(parts, &located.path).unwrap_or_default();
    let scan = scan_numbering(&xml);
    let mut named: Vec<i64> = Vec::new();
    for (path, bytes) in parts {
        if path.starts_with(&located.folder) && path.to_ascii_lowercase().ends_with(".xml") {
            let text = String::from_utf8_lossy(bytes);
            named.extend(referenced_num_ids(&text));
        }
    }
    let unmarked: Vec<i64> = referenced.iter().copied().collect();
    let previous = ASSIGNED.with(|m| m.borrow().get(&skey).cloned().unwrap_or_default());
    let recorded: Vec<ListDefinitionIds> = previous.values().copied().collect();

    let mut source_num_ids: HashSet<i64> = source.num_ids.clone();
    if model.is_obj() {
        for num in model.get("nums").items() {
            if let Js::Num(n) = num.get("numId")
                && n.is_finite()
            {
                source_num_ids.insert(n as i64);
            }
        }
    }
    let mut source_abstract_num_ids: HashSet<i64> = source.abstract_num_ids.clone();
    if model.is_obj() {
        for abs in model.get("abstractNums").items() {
            if let Js::Num(n) = abs.get("abstractNumId")
                && n.is_finite()
            {
                source_abstract_num_ids.insert(n as i64);
            }
        }
    }

    let mut num_ids: Vec<i64> = scan.num_ids.clone();
    num_ids.extend(source_num_ids.iter().copied());
    num_ids.extend(named.iter().copied());
    num_ids.extend(unmarked.iter().copied());
    num_ids.extend(recorded.iter().map(|ids| ids.num_id));

    let mut abstract_num_ids: Vec<i64> = scan.abstract_num_ids.clone();
    abstract_num_ids.extend(source_abstract_num_ids.iter().copied());
    abstract_num_ids.extend(recorded.iter().map(|ids| ids.abstract_num_id));

    let mut kept: HashMap<String, ListDefinitionIds> = HashMap::new();
    let mut carried: HashMap<String, i64> = HashMap::new();
    let mut taken_num_ids: HashSet<i64> = HashSet::new();
    let mut taken_abstract_num_ids: HashSet<i64> = HashSet::new();
    let mut decided: HashSet<String> = HashSet::new();

    let mut sorted_defs: Vec<&CreatedListDefinition> = definitions.iter().collect();
    sorted_defs.sort_by(|a, b| js::cmp16(&a.key, &b.key));
    for definition in sorted_defs {
        if !decided.insert(definition.key.clone()) {
            continue;
        }
        let carriers = carriers_of(&scan, definition);
        if let Some(&given) = previous.get(&definition.key) {
            let own = carriers.iter().copied().find(|carrier| {
                carrier.abstract_num_id == given.abstract_num_id
                    && scan.lists.iter().all(|list| {
                        list.abstract_num_id != Some(given.abstract_num_id)
                            || list.num_id == given.num_id
                    })
            });
            let rest_scan;
            let rest = if let Some(own_carrier) = own {
                let mut spans: Vec<&ElementSpan> = vec![&own_carrier.element];
                for list in &scan.lists {
                    if list.abstract_num_id == Some(given.abstract_num_id) {
                        spans.push(&list.element);
                    }
                }
                rest_scan = scan_numbering(&blanked_out(&xml, &spans));
                &rest_scan
            } else {
                &scan
            };
            let shared = previous.iter().any(|(k, ids)| {
                k != &definition.key
                    && (ids.num_id == given.num_id || ids.abstract_num_id == given.abstract_num_id)
            });
            let free = !rest.num_ids.contains(&given.num_id)
                && !rest.abstract_num_ids.contains(&given.abstract_num_id)
                && !unmarked.contains(&given.num_id)
                && (own.is_some() || !named.contains(&given.num_id))
                && !shared
                && !taken_num_ids.contains(&given.num_id)
                && !taken_abstract_num_ids.contains(&given.abstract_num_id);
            if free {
                kept.insert(definition.key.clone(), given);
                taken_num_ids.insert(given.num_id);
                taken_abstract_num_ids.insert(given.abstract_num_id);
            }
            continue;
        }
        for carrier in carriers {
            let abstract_num_id = carrier.abstract_num_id;
            let num_id = scan.pointers.get(&abstract_num_id).copied();
            if source_abstract_num_ids.contains(&abstract_num_id)
                || taken_abstract_num_ids.contains(&abstract_num_id)
                || recorded
                    .iter()
                    .any(|ids| ids.abstract_num_id == abstract_num_id)
            {
                continue;
            }
            if let Some(nid) = num_id
                && (source_num_ids.contains(&nid)
                    || taken_num_ids.contains(&nid)
                    || unmarked.contains(&nid)
                    || recorded.iter().any(|ids| ids.num_id == nid))
            {
                continue;
            }
            carried.insert(definition.key.clone(), abstract_num_id);
            taken_abstract_num_ids.insert(abstract_num_id);
            if let Some(nid) = num_id {
                kept.insert(
                    definition.key.clone(),
                    ListDefinitionIds {
                        num_id: nid,
                        abstract_num_id,
                    },
                );
                taken_num_ids.insert(nid);
            }
            break;
        }
    }

    let keys: Vec<String> = definitions.iter().map(|d| d.key.clone()).collect();
    let ids = saved_list_definition_ids(&num_ids, &abstract_num_ids, &keys, &kept);
    let saved: Vec<SavedListDefinition> = definitions
        .iter()
        .filter_map(|def| {
            let given = ids.get(&def.key)?;
            Some(SavedListDefinition {
                key: def.key.clone(),
                kind: def.kind.clone(),
                level_formats: def.level_formats.clone(),
                level_texts: def.level_texts.clone(),
                num_id: given.num_id,
                abstract_num_id: carried
                    .get(&def.key)
                    .copied()
                    .unwrap_or(given.abstract_num_id),
            })
        })
        .collect();

    Ok(PlannedListDefinitions {
        definitions: saved,
        session_key: skey,
        first_written,
    })
}

fn start_tags(xml: &str, name: &str) -> Vec<String> {
    let masked = mask_comments_and_cdata(xml);
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(rel) = masked[pos..].find('<') {
        let index = pos + rel;
        if let Some((closing, tag_name, _, _, next_pos)) = parse_tag_at(&masked, index) {
            if !closing {
                let local = match tag_name.find(':') {
                    Some(c) => &tag_name[c + 1..],
                    None => tag_name,
                };
                if local == name {
                    out.push(masked[index..next_pos].to_owned());
                }
            }
            pos = next_pos;
        } else {
            pos = index + 1;
        }
    }
    out
}

fn append_to_root(xml: &str, name: &str, child: impl FnOnce(&str) -> String) -> Result<String> {
    let blanked = mask_comments_and_cdata(xml);
    let mut pos = 0;
    let mut found = None;
    while let Some(rel) = blanked[pos..].find('<') {
        let index = pos + rel;
        if let Some((closing, tag_name, _, self_closing, next_pos)) = parse_tag_at(&blanked, index)
        {
            if !closing {
                let (prefix, local) = match tag_name.find(':') {
                    Some(c) => (Some(&tag_name[..c]), &tag_name[c + 1..]),
                    None => (None, tag_name),
                };
                if local == name {
                    found = Some((index, next_pos, prefix.map(str::to_owned), self_closing));
                    break;
                }
            }
            pos = next_pos;
        } else {
            pos = index + 1;
        }
    }
    let Some((index, end, prefix_opt, self_closing)) = found else {
        throw!("The package part has no {name} element");
    };
    let prefix = match prefix_opt {
        None => String::new(),
        Some(p) => format!("{p}:"),
    };
    let entry = child(&prefix);
    if self_closing {
        let open = format!("{}>", xml[index..end - 2].trim_end());
        return Ok(format!(
            "{}{open}{entry}</{prefix}{name}>{}",
            &xml[..index],
            &xml[end..]
        ));
    }
    let close_needle = format!("</{prefix}{name}");
    let Some(close) = blanked.rfind(&close_needle) else {
        throw!("The package part has no {name} end");
    };
    Ok(format!("{}{entry}{}", &xml[..close], &xml[close..]))
}

fn abstract_num_xml(spelling: &NumberingSpelling, def: &SavedListDefinition) -> String {
    let e = &spelling.element;
    let a = &spelling.attribute;
    let decl = &spelling.declaration;
    let mut levels = String::new();
    for (level, value) in def.level_texts.iter().take(LEVELS).enumerate() {
        let format = def
            .level_formats
            .get(level)
            .map(String::as_str)
            .unwrap_or("decimal");
        let right = format == "lowerRoman";
        let font = if def.kind == "bullet" {
            bullet_font(value)
        } else {
            None
        };
        let fonts = match font {
            None => String::new(),
            Some(f) => format!(
                "<{e}rPr><{e}rFonts {a}ascii=\"{f}\" {a}hAnsi=\"{f}\" {a}hint=\"default\"/></{e}rPr>"
            ),
        };
        levels.push_str(&format!(
            "<{e}lvl {a}ilvl=\"{level}\"><{e}start {a}val=\"1\"/><{e}numFmt {a}val=\"{}\"/>\
             <{e}lvlText {a}val=\"{}\"/><{e}lvlJc {a}val=\"{}\"/>\
             <{e}pPr><{e}ind {a}left=\"{}\" {a}hanging=\"{}\"/></{e}pPr>{fonts}</{e}lvl>",
            attribute_value(format),
            attribute_value(value),
            if right { "right" } else { "left" },
            720 * (level + 1),
            if right { 180 } else { 360 }
        ));
    }
    format!(
        "<{e}abstractNum{decl} {a}abstractNumId=\"{}\">\
         <{e}multiLevelType {a}val=\"hybridMultilevel\"/>\
         <{e}name {a}val=\"{}\"/>{levels}</{e}abstractNum>",
        attribute_value(&def.abstract_num_id.to_string()),
        attribute_value(&format!("{CARRIER}{}", def.key))
    )
}

fn num_xml(spelling: &NumberingSpelling, def: &SavedListDefinition) -> String {
    let e = &spelling.element;
    let a = &spelling.attribute;
    let decl = &spelling.declaration;
    format!(
        "<{e}num{decl} {a}numId=\"{}\"><{e}abstractNumId {a}val=\"{}\"/></{e}num>",
        attribute_value(&def.num_id.to_string()),
        attribute_value(&def.abstract_num_id.to_string())
    )
}

pub(crate) fn numbering_with_list_definitions(
    xml: Option<&str>,
    definitions: &[SavedListDefinition],
) -> Result<String> {
    let default_source = format!("{XML_DECLARATION}<w:numbering xmlns:w=\"{W}\"></w:numbering>");
    let source = xml.unwrap_or(&default_source);
    let scan = scan_numbering(source);
    let Some(root) = scan.root.as_ref() else {
        throw!("The numbering part has no numbering element");
    };
    let spelling = numbering_spelling(&scan);
    let mut abstracts = String::new();
    for def in definitions {
        let created = CreatedListDefinition {
            key: def.key.clone(),
            kind: def.kind.clone(),
            level_formats: def.level_formats.clone(),
            level_texts: def.level_texts.clone(),
        };
        if !carriers_of(&scan, &created)
            .iter()
            .any(|c| c.abstract_num_id == def.abstract_num_id)
        {
            abstracts.push_str(&abstract_num_xml(&spelling, def));
        }
    }
    let mut nums = String::new();
    for def in definitions {
        if !scan
            .lists
            .iter()
            .any(|l| l.num_id == def.num_id && l.abstract_num_id == Some(def.abstract_num_id))
        {
            nums.push_str(&num_xml(&spelling, def));
        }
    }
    if abstracts.is_empty() && nums.is_empty() {
        return Ok(source.to_owned());
    }
    if root.self_closing {
        let open = format!("{}>", source[root.index..root.end - 2].trim_end());
        return Ok(format!(
            "{}{open}{abstracts}{nums}</{}>{}",
            &source[..root.index],
            root.name,
            &source[root.end..]
        ));
    }
    if !root.closed {
        throw!("The numbering part has no numbering end");
    }
    let close = root.body_end;
    let cleanup = scan.cleanup.as_ref().map(|c| c.index);
    let last_abstract_num = scan.abstract_nums.last();
    let last_num = scan.nums.last();
    let abstract_at = last_abstract_num
        .map(|e| e.end)
        .or_else(|| scan.nums.first().map(|e| e.index))
        .or(cleanup)
        .unwrap_or(close);
    let num_at = abstract_at.max(last_num.map(|e| e.end).or(cleanup).unwrap_or(close));
    Ok(format!(
        "{}{abstracts}{}{nums}{}",
        &source[..abstract_at],
        &source[abstract_at..num_at],
        &source[num_at..]
    ))
}

pub(crate) fn write_list_definition_parts(
    parts: &mut IndexMap<String, Rc<Vec<u8>>>,
    definitions: &[SavedListDefinition],
) -> Result<bool> {
    let located = numbering_part(parts)?;
    let source = decode_part(parts, &located.path);
    let written = numbering_with_list_definitions(source.as_deref(), definitions)?;
    if source.as_deref() == Some(written.as_str()) {
        return Ok(false);
    }
    parts.insert(located.path.clone(), Rc::new(written.into_bytes()));
    if !located.related {
        let relationships = located.relationships.unwrap_or_else(|| {
            format!("{XML_DECLARATION}<Relationships xmlns=\"{RELATIONSHIPS}\"></Relationships>")
        });
        let mut taken: HashSet<String> = located.ids.into_iter().collect();
        for tag in start_tags(&relationships, "Relationship") {
            if let Some(id) = attribute_of(&tag, "Id") {
                taken.insert(id);
            }
        }
        let mut next = 1usize;
        while taken.contains(&format!("rId{next}")) {
            next += 1;
        }
        let target = escape_xml(&located.path[located.folder.len()..]);
        let updated = append_to_root(&relationships, "Relationships", |prefix| {
            format!(
                "<{prefix}Relationship Id=\"rId{next}\" Type=\"{NUMBERING_RELATIONSHIP}\" Target=\"{target}\"/>"
            )
        })?;
        parts.insert(located.relationships_path, Rc::new(updated.into_bytes()));
    }
    let types = decode_part(parts, "[Content_Types].xml");
    let named = format!("/{}", located.path).to_ascii_lowercase();
    if source.is_none()
        && let Some(types_xml) = types
        && !start_tags(&types_xml, "Override").iter().any(|tag| {
            attribute_of(tag, "PartName").is_some_and(|p| p.to_ascii_lowercase() == named)
        })
    {
        let updated = append_to_root(&types_xml, "Types", |prefix| {
            format!(
                "<{prefix}Override PartName=\"/{}\" ContentType=\"{NUMBERING_CONTENT_TYPE}\"/>",
                escape_xml(&located.path)
            )
        })?;
        parts.insert(
            "[Content_Types].xml".to_owned(),
            Rc::new(updated.into_bytes()),
        );
    }
    Ok(true)
}
