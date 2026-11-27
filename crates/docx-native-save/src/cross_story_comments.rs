//! Port of `packages/docx/src/yrs/crossStoryComments.ts`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;

use crate::js::{Js, Marks, Result};
use crate::session::Session;
use crate::table_row_spans::seeded_cell_indices;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CommentMarkKind {
    Start,
    End,
    Reference,
}

#[derive(Clone, Debug)]
pub(crate) struct SourceCommentMark {
    pub story: String,
    pub part: String,
    pub order: usize,
    pub carried: bool,
    pub direct: bool,
    pub paragraph: Option<Js>,
    pub index: Option<usize>,
    pub carrier: Option<Js>,
}

#[derive(Clone, Debug)]
pub(crate) struct CrossingComment {
    pub start: SourceCommentMark,
    pub end: SourceCommentMark,
    #[allow(dead_code)]
    pub reference: SourceCommentMark,
}

fn kind_of(type_name: Option<&str>) -> Option<CommentMarkKind> {
    match type_name? {
        "commentRangeStart" => Some(CommentMarkKind::Start),
        "commentRangeEnd" => Some(CommentMarkKind::End),
        "commentReference" => Some(CommentMarkKind::Reference),
        _ => None,
    }
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_carrier(type_name: Option<&str>) -> bool {
    matches!(
        type_name,
        Some("opaqueDrawing" | "shape" | "drawing" | "chart")
    )
}

fn is_between_end_and_ref(type_name: Option<&str>) -> bool {
    matches!(
        type_name,
        Some("commentRangeStart" | "commentRangeEnd" | "bookmarkStart" | "bookmarkEnd")
    )
}

/// Scans `/<w:comment(RangeStart|RangeEnd|Reference)\b[^>]*?\bw:id=\\?"(\d+)\\?"/g`.
pub(crate) fn scan_xml_comment_marks(text: &str) -> Vec<(CommentMarkKind, i64, usize, usize)> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut pos = 0;
    while let Some(rel) = text[pos..].find("<w:comment") {
        let start = pos + rel;
        let after_prefix = start + "<w:comment".len();
        let (kind, kind_len) = if text[after_prefix..].starts_with("RangeStart") {
            (CommentMarkKind::Start, "RangeStart".len())
        } else if text[after_prefix..].starts_with("RangeEnd") {
            (CommentMarkKind::End, "RangeEnd".len())
        } else if text[after_prefix..].starts_with("Reference") {
            (CommentMarkKind::Reference, "Reference".len())
        } else {
            pos = after_prefix;
            continue;
        };
        let after_kind = after_prefix + kind_len;
        if after_kind < bytes.len() && is_word_byte(bytes[after_kind]) {
            pos = after_prefix;
            continue;
        }
        let Some(gt_rel) = text[after_kind..].find('>') else {
            pos = after_kind;
            continue;
        };
        let tag_end = after_kind + gt_rel;
        let tag_inner = &text[after_kind..tag_end];
        let mut search = 0;
        let mut matched = None;
        while let Some(id_rel) = tag_inner[search..].find("w:id=") {
            let id_start = search + id_rel;
            let abs_id_start = after_kind + id_start;
            if abs_id_start > 0 && is_word_byte(bytes[abs_id_start - 1]) {
                search = id_start + 1;
                continue;
            }
            let mut cur = id_start + "w:id=".len();
            if tag_inner.as_bytes().get(cur) == Some(&b'\\') {
                cur += 1;
            }
            if tag_inner.as_bytes().get(cur) != Some(&b'"') {
                search = id_start + 1;
                continue;
            }
            cur += 1;
            let digits_start = cur;
            while cur < tag_inner.len() && tag_inner.as_bytes()[cur].is_ascii_digit() {
                cur += 1;
            }
            if cur == digits_start {
                search = id_start + 1;
                continue;
            }
            let digits_end = cur;
            if tag_inner.as_bytes().get(cur) == Some(&b'\\') {
                cur += 1;
            }
            if tag_inner.as_bytes().get(cur) != Some(&b'"') {
                search = id_start + 1;
                continue;
            }
            if let Ok(id) = tag_inner[digits_start..digits_end].parse::<i64>() {
                matched = Some((kind, id, start, tag_end + 1));
                break;
            }
            search = id_start + 1;
        }
        if let Some(m) = matched {
            out.push(m);
            pos = tag_end + 1;
        } else {
            pos = after_kind;
        }
    }
    out
}

fn marks_in(value: &Js) -> Vec<(CommentMarkKind, i64)> {
    let mut found: IndexMap<(CommentMarkKind, i64), ()> = IndexMap::new();
    fn visit(node: &Js, found: &mut IndexMap<(CommentMarkKind, i64), ()>) {
        match node {
            Js::Str(s) => {
                if s.contains("<w:comment") {
                    for (kind, id, _, _) in scan_xml_comment_marks(s) {
                        found.insert((kind, id), ());
                    }
                }
            }
            Js::Arr(_) => {
                for child in node.items() {
                    visit(&child, found);
                }
            }
            Js::Obj(_) => {
                if let Some(kind) = kind_of(node.get("type").as_str())
                    && let Js::Num(n) = node.get("id")
                    && n.is_finite()
                {
                    found.insert((kind, n as i64), ());
                }
                for (_, child) in node.entries() {
                    visit(&child, found);
                }
            }
            _ => {}
        }
    }
    visit(value, &mut found);
    found.into_keys().collect()
}

pub(crate) fn holds_comment_mark(value: &Js, kind: CommentMarkKind, id: i64) -> bool {
    match value {
        Js::Str(s) => {
            if s.contains("<w:comment")
                && scan_xml_comment_marks(s)
                    .iter()
                    .any(|(held, held_id, _, _)| *held == kind && *held_id == id)
            {
                return true;
            }
            if !s.starts_with('{') && !s.starts_with('[') {
                return false;
            }
            match Js::parse(s) {
                Ok(parsed) => holds_comment_mark(&parsed, kind, id),
                Err(_) => false,
            }
        }
        Js::Arr(_) => value
            .items()
            .iter()
            .any(|child| holds_comment_mark(child, kind, id)),
        Js::Obj(_) => {
            if kind_of(value.get("type").as_str()) == Some(kind)
                && let Js::Num(n) = value.get("id")
                && n == id as f64
            {
                return true;
            }
            value
                .entries()
                .iter()
                .any(|(_, child)| holds_comment_mark(child, kind, id))
        }
        _ => false,
    }
}

fn reference_follows_end(end: &SourceCommentMark, reference: &SourceCommentMark) -> bool {
    if !end.direct || !reference.direct {
        return false;
    }
    let (Some(ep), Some(rp)) = (&end.paragraph, &reference.paragraph) else {
        return false;
    };
    if !ep.strict_eq(rp) {
        return false;
    }
    let (Some(ei), Some(ri)) = (end.index, reference.index) else {
        return false;
    };
    if ei >= ri {
        return false;
    }
    let items = ep.get("content").items();
    items[ei + 1..ri].iter().all(|item| {
        let t_val = item.get("type");
        let t = t_val.as_str();
        is_between_end_and_ref(t)
            || (t == Some("run")
                && item
                    .get("content")
                    .items()
                    .iter()
                    .all(|c| c.get("type").as_str() == Some("commentReference")))
    })
}

fn carried_together(end: &SourceCommentMark, reference: &SourceCommentMark) -> bool {
    end.carried
        && reference.carried
        && match (&end.carrier, &reference.carrier) {
            (Some(a), Some(b)) => a.strict_eq(b),
            _ => false,
        }
}

#[derive(Default)]
struct FoundMarks {
    start: Vec<SourceCommentMark>,
    end: Vec<SourceCommentMark>,
    reference: Vec<SourceCommentMark>,
}

pub(crate) fn cross_story_comments(
    session: &Session,
    document: &Js,
) -> Result<IndexMap<i64, CrossingComment>> {
    let mut marks: IndexMap<i64, FoundMarks> = IndexMap::new();
    let mut order: usize = 0;
    let mut seen: HashSet<String> = HashSet::new();

    fn add(
        marks: &mut IndexMap<i64, FoundMarks>,
        kind: CommentMarkKind,
        id: i64,
        mark: SourceCommentMark,
    ) {
        let entry = marks.entry(id).or_default();
        match kind {
            CommentMarkKind::Start => entry.start.push(mark),
            CommentMarkKind::End => entry.end.push(mark),
            CommentMarkKind::Reference => entry.reference.push(mark),
        }
    }

    fn walk_paragraph(
        story: &str,
        part: &str,
        block: &Js,
        marks: &mut IndexMap<i64, FoundMarks>,
        order: &mut usize,
    ) {
        for (index, item) in block.get("content").items().iter().enumerate() {
            let item_type = item.get("type").as_str().map(str::to_owned);
            let kind = kind_of(item_type.as_deref());
            if let Some(k) = kind
                && k != CommentMarkKind::Reference
                && let Js::Num(n) = item.get("id")
                && n.is_finite()
            {
                *order += 1;
                add(
                    marks,
                    k,
                    n as i64,
                    SourceCommentMark {
                        story: story.to_owned(),
                        part: part.to_owned(),
                        order: *order,
                        carried: false,
                        direct: true,
                        paragraph: Some(block.clone()),
                        index: Some(index),
                        carrier: None,
                    },
                );
                continue;
            }
            if item_type.as_deref() != Some("run") {
                for (held, id) in marks_in(item) {
                    *order += 1;
                    add(
                        marks,
                        held,
                        id,
                        SourceCommentMark {
                            story: story.to_owned(),
                            part: part.to_owned(),
                            order: *order,
                            carried: false,
                            direct: false,
                            paragraph: Some(block.clone()),
                            index: Some(index),
                            carrier: None,
                        },
                    );
                }
                continue;
            }
            let contents = item.get("content").items();
            for (at, content) in contents.iter().enumerate() {
                let ctype_val = content.get("type");
                let ctype = ctype_val.as_str();
                if ctype == Some("commentReference") {
                    let first = contents[..at]
                        .iter()
                        .all(|before| before.get("type").as_str() == Some("commentReference"));
                    if let Js::Num(n) = content.get("id")
                        && n.is_finite()
                    {
                        *order += 1;
                        add(
                            marks,
                            CommentMarkKind::Reference,
                            n as i64,
                            SourceCommentMark {
                                story: story.to_owned(),
                                part: part.to_owned(),
                                order: *order,
                                carried: false,
                                direct: first,
                                paragraph: Some(block.clone()),
                                index: Some(index),
                                carrier: None,
                            },
                        );
                    }
                } else if is_carrier(ctype) {
                    for (held, id) in marks_in(content) {
                        *order += 1;
                        add(
                            marks,
                            held,
                            id,
                            SourceCommentMark {
                                story: story.to_owned(),
                                part: part.to_owned(),
                                order: *order,
                                carried: true,
                                direct: false,
                                paragraph: Some(block.clone()),
                                index: Some(index),
                                carrier: Some(content.clone()),
                            },
                        );
                    }
                }
            }
        }
    }

    fn walk_blocks(
        story: &str,
        part: &str,
        content: &Js,
        marks: &mut IndexMap<i64, FoundMarks>,
        order: &mut usize,
        seen: &mut HashSet<String>,
    ) -> Result<()> {
        if !seen.insert(story.to_owned()) {
            return Ok(());
        }
        let mut table_index = 0usize;
        let mut sdt_index = 0usize;
        for block in content.items() {
            match block.get("type").as_str() {
                Some("paragraph") => walk_paragraph(story, part, &block, marks, order),
                Some("blockSdt") => {
                    let sub = format!("{story}:sdt{sdt_index}");
                    sdt_index += 1;
                    walk_blocks(&sub, part, &block.get("content"), marks, order, seen)?;
                }
                Some("table") => {
                    let table = table_index;
                    table_index += 1;
                    let seeded = seeded_cell_indices(&block)?;
                    let rows = block.get("rows").items();
                    for (row_index, cells) in seeded.items().iter().enumerate() {
                        let row_cells = rows[row_index].get("cells").items();
                        for (ordinal, cell_idx) in cells.items().iter().enumerate() {
                            let ci = crate::js::to_number(cell_idx) as usize;
                            let sub = format!("{story}:t{table}:r{row_index}c{ordinal}");
                            walk_blocks(
                                &sub,
                                part,
                                &row_cells[ci].get("content"),
                                marks,
                                order,
                                seen,
                            )?;
                        }
                    }
                }
                _ => {
                    for (held, id) in marks_in(&block) {
                        *order += 1;
                        add(
                            marks,
                            held,
                            id,
                            SourceCommentMark {
                                story: story.to_owned(),
                                part: part.to_owned(),
                                order: *order,
                                carried: false,
                                direct: false,
                                paragraph: None,
                                index: None,
                                carrier: None,
                            },
                        );
                    }
                }
            }
        }
        Ok(())
    }

    let pkg = document.get("package");
    walk_blocks(
        "body",
        "body",
        &pkg.path(&["document", "content"]),
        &mut marks,
        &mut order,
        &mut seen,
    )?;
    for entries in [pkg.get("headers"), pkg.get("footers")] {
        for (r_id, part) in entries.map_entries() {
            let s = session.header_footer_story(&r_id);
            walk_blocks(
                &s,
                &s,
                &part.get("content"),
                &mut marks,
                &mut order,
                &mut seen,
            )?;
        }
    }
    for note in pkg.get("footnotes").items() {
        let s = format!("fn:{}", crate::js::to_js_string(&note.get("id")));
        walk_blocks(
            &s,
            &s,
            &note.get("content"),
            &mut marks,
            &mut order,
            &mut seen,
        )?;
    }
    for note in pkg.get("endnotes").items() {
        let s = format!("en:{}", crate::js::to_js_string(&note.get("id")));
        walk_blocks(
            &s,
            &s,
            &note.get("content"),
            &mut marks,
            &mut order,
            &mut seen,
        )?;
    }

    let mut crossing = IndexMap::new();
    for (id, found) in marks {
        if found.start.len() != 1 || found.end.len() != 1 || found.reference.len() != 1 {
            continue;
        }
        let start = found.start.into_iter().next().unwrap();
        let end = found.end.into_iter().next().unwrap();
        let reference = found.reference.into_iter().next().unwrap();
        let across_stories = start.story != end.story || start.carried || end.carried;
        let one_part = start.part == end.part && end.part == reference.part;
        let start_first = start.order < end.order;
        let start_held = start.direct || start.carried;
        let reference_after_end =
            reference_follows_end(&end, &reference) || carried_together(&end, &reference);
        if across_stories && one_part && start_first && start_held && reference_after_end {
            crossing.insert(
                id,
                CrossingComment {
                    start,
                    end,
                    reference,
                },
            );
        }
    }
    Ok(crossing)
}

thread_local! {
    static FALLBACKS: RefCell<HashMap<usize, HashSet<i64>>> = RefCell::new(HashMap::new());
    static WRITTEN_WHOLE: Marks<IndexMap<i64, String>> = Marks::new();
}

fn session_key(session: &Session) -> usize {
    session.core as *const _ as usize
}

pub(crate) fn with_crossing_fallback<T>(
    session: &Session,
    ids: HashSet<i64>,
    project: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let key = session_key(session);
    let previous = FALLBACKS.with(|f| f.borrow_mut().insert(key, ids));
    let res = project();
    FALLBACKS.with(|f| {
        if let Some(prev) = previous {
            f.borrow_mut().insert(key, prev);
        } else {
            f.borrow_mut().remove(&key);
        }
    });
    res
}

pub(crate) fn crossing_fallback(session: &Session) -> HashSet<i64> {
    let key = session_key(session);
    FALLBACKS.with(|f| f.borrow().get(&key).cloned().unwrap_or_default())
}

pub(crate) fn note_written_whole(document: &Js, whole: IndexMap<i64, String>) {
    if !whole.is_empty() {
        WRITTEN_WHOLE.with(|m| m.set(document, whole));
    }
}

pub(crate) fn crossing_written_whole(document: &Js) -> IndexMap<i64, String> {
    WRITTEN_WHOLE.with(|m| m.get(document).unwrap_or_default())
}

pub(crate) fn prune_written_whole() {
    WRITTEN_WHOLE.with(Marks::clear);
}
