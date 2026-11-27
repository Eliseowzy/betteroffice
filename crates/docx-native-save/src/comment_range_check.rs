//! Port of `packages/docx/src/yrs/commentRangeCheck.ts`.

use std::collections::HashSet;

use indexmap::IndexMap;

use crate::cross_story_comments::{
    CommentMarkKind, crossing_written_whole, scan_xml_comment_marks, with_crossing_fallback,
};
use crate::js::{Js, Result};
use crate::session::Session;

#[derive(Clone, Debug)]
struct Placed {
    kind: CommentMarkKind,
    paragraph: Option<Js>,
    index: Option<usize>,
    in_run: Option<usize>,
    markup: Option<String>,
    from: Option<usize>,
    to: Option<usize>,
}

#[derive(Clone, Debug)]
struct ModelCommentMark {
    kind: CommentMarkKind,
    part: String,
    order: usize,
    paragraph: Option<Js>,
    index: Option<usize>,
    in_run: Option<usize>,
    markup: Option<String>,
    from: Option<usize>,
    to: Option<usize>,
}

fn kind_of(type_name: Option<&str>) -> Option<CommentMarkKind> {
    match type_name? {
        "commentRangeStart" => Some(CommentMarkKind::Start),
        "commentRangeEnd" => Some(CommentMarkKind::End),
        "commentReference" => Some(CommentMarkKind::Reference),
        _ => None,
    }
}

fn is_between(type_name: Option<&str>) -> bool {
    matches!(
        type_name,
        Some("commentRangeStart" | "commentRangeEnd" | "bookmarkStart" | "bookmarkEnd")
    )
}

fn is_carrier(type_name: Option<&str>) -> bool {
    matches!(
        type_name,
        Some("opaqueDrawing" | "shape" | "drawing" | "chart")
    )
}

fn has_markup_content(slice: &str) -> bool {
    const TAGS: [&str; 15] = [
        "t",
        "tab",
        "br",
        "cr",
        "sym",
        "noBreakHyphen",
        "softHyphen",
        "delText",
        "instrText",
        "fldChar",
        "fldSimple",
        "drawing",
        "pict",
        "object",
        "p",
    ];
    let bytes = slice.as_bytes();
    let mut pos = 0;
    while let Some(rel) = slice[pos..].find("<w:") {
        let after = pos + rel + 3;
        for tag in TAGS {
            if slice[after..].starts_with(tag) {
                let end = after + tag.len();
                let boundary = end >= bytes.len()
                    || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
                if boundary {
                    return true;
                }
            }
        }
        pos = after;
    }
    false
}

fn in_markup(text: &str, id: i64) -> Vec<Placed> {
    if (text.starts_with('{') || text.starts_with('['))
        && let Ok(parsed) = Js::parse(text)
    {
        return carried(&parsed, id);
    }
    if !text.contains("<w:comment") {
        return Vec::new();
    }
    scan_xml_comment_marks(text)
        .into_iter()
        .filter(|(_, mid, _, _)| *mid == id)
        .map(|(kind, _, from, to)| Placed {
            kind,
            paragraph: None,
            index: None,
            in_run: None,
            markup: Some(text.to_owned()),
            from: Some(from),
            to: Some(to),
        })
        .collect()
}

fn carried(value: &Js, id: i64) -> Vec<Placed> {
    let mut strings: Vec<String> = Vec::new();
    let mut typed: Vec<Placed> = Vec::new();

    fn visit(node: &Js, id: i64, strings: &mut Vec<String>, typed: &mut Vec<Placed>) {
        match node {
            Js::Str(s) => strings.push((**s).to_owned()),
            Js::Arr(_) => {
                for child in node.items() {
                    visit(&child, id, strings, typed);
                }
            }
            Js::Obj(_) => {
                if node.get("type").as_str() == Some("paragraph") && node.get("content").is_arr() {
                    typed.extend(in_paragraph(node, id));
                    return;
                }
                if let Some(kind) = kind_of(node.get("type").as_str())
                    && let Js::Num(n) = node.get("id")
                    && n == id as f64
                {
                    typed.push(Placed {
                        kind,
                        paragraph: None,
                        index: None,
                        in_run: None,
                        markup: None,
                        from: None,
                        to: None,
                    });
                }
                for (_, child) in node.entries() {
                    visit(&child, id, strings, typed);
                }
            }
            _ => {}
        }
    }

    visit(value, id, &mut strings, &mut typed);
    let mut best: Vec<Placed> = Vec::new();
    for text in strings {
        let marks = in_markup(&text, id);
        if marks.len() > best.len() {
            best = marks;
        }
    }
    if typed.len() > best.len() {
        typed
    } else {
        best
    }
}

fn in_paragraph(paragraph: &Js, id: i64) -> Vec<Placed> {
    let mut marks = Vec::new();
    for (index, item) in paragraph.get("content").items().iter().enumerate() {
        let t_val = item.get("type");
        let t = t_val.as_str();
        if matches!(t, Some("commentRangeStart" | "commentRangeEnd")) {
            if let Js::Num(n) = item.get("id")
                && n == id as f64
            {
                marks.push(Placed {
                    kind: kind_of(t).unwrap(),
                    paragraph: Some(paragraph.clone()),
                    index: Some(index),
                    in_run: None,
                    markup: None,
                    from: None,
                    to: None,
                });
            }
            continue;
        }
        if t != Some("run") {
            marks.extend(carried(item, id));
            continue;
        }
        for (in_run, content) in item.get("content").items().iter().enumerate() {
            let ct_val = content.get("type");
            let ct = ct_val.as_str();
            if ct == Some("commentReference") {
                if let Js::Num(n) = content.get("id")
                    && n == id as f64
                {
                    marks.push(Placed {
                        kind: CommentMarkKind::Reference,
                        paragraph: Some(paragraph.clone()),
                        index: Some(index),
                        in_run: Some(in_run),
                        markup: None,
                        from: None,
                        to: None,
                    });
                }
            } else if is_carrier(ct) {
                marks.extend(carried(content, id));
            }
        }
    }
    marks
}

fn in_blocks(blocks: &Js, id: i64) -> Vec<Placed> {
    let mut marks = Vec::new();
    for block in blocks.items() {
        match block.get("type").as_str() {
            Some("paragraph") => marks.extend(in_paragraph(&block, id)),
            Some("table") => {
                for row in block.get("rows").items() {
                    for cell in row.get("cells").items() {
                        marks.extend(in_blocks(&cell.get("content"), id));
                    }
                }
            }
            Some("blockSdt") => marks.extend(in_blocks(&block.get("content"), id)),
            _ => marks.extend(carried(&block, id)),
        }
    }
    marks
}

fn model_comment_marks(document: &Js, id: i64) -> Vec<ModelCommentMark> {
    let pkg = document.get("package");
    let mut parts: Vec<(String, Js)> =
        vec![("body".to_owned(), pkg.path(&["document", "content"]))];
    for (r_id, part) in pkg.get("headers").map_entries() {
        parts.push((format!("header:{r_id}"), part.get("content")));
    }
    for (r_id, part) in pkg.get("footers").map_entries() {
        parts.push((format!("footer:{r_id}"), part.get("content")));
    }
    for note in pkg.get("footnotes").items() {
        parts.push(("footnotes".to_owned(), note.get("content")));
    }
    for note in pkg.get("endnotes").items() {
        parts.push(("endnotes".to_owned(), note.get("content")));
    }
    let mut marks = Vec::new();
    for (part, content) in parts {
        for placed in in_blocks(&content, id) {
            let order = marks.len();
            marks.push(ModelCommentMark {
                kind: placed.kind,
                part: part.clone(),
                order,
                paragraph: placed.paragraph,
                index: placed.index,
                in_run: placed.in_run,
                markup: placed.markup,
                from: placed.from,
                to: placed.to,
            });
        }
    }
    marks
}

fn reference_follows(end: &ModelCommentMark, reference: &ModelCommentMark) -> bool {
    if let Some(end_markup) = &end.markup {
        return reference.markup.as_deref() == Some(end_markup.as_str())
            && end.to <= reference.from
            && !has_markup_content(&end_markup[end.to.unwrap()..reference.from.unwrap()]);
    }
    let (Some(ep), Some(rp), Some(in_run)) =
        (&end.paragraph, &reference.paragraph, reference.in_run)
    else {
        return false;
    };
    if !ep.strict_eq(rp) {
        return false;
    }
    let (Some(ei), Some(ri)) = (end.index, reference.index) else {
        return false;
    };
    let items = ep.get("content").items();
    if ei >= ri
        || items
            .get(ri)
            .and_then(|r| r.get("type").as_str().map(str::to_owned))
            .as_deref()
            != Some("run")
    {
        return false;
    }
    let run = &items[ri];
    let between_ok = items[ei + 1..ri].iter().all(|item| {
        let t_val = item.get("type");
        let t = t_val.as_str();
        is_between(t)
            || (t == Some("run")
                && item
                    .get("content")
                    .items()
                    .iter()
                    .all(|c| c.get("type").as_str() == Some("commentReference")))
    });
    let run_prefix_ok = run.get("content").items()[..in_run]
        .iter()
        .all(|c| c.get("type").as_str() == Some("commentReference"));
    between_ok && run_prefix_ok
}

fn comment_range_well_formed(document: &Js, id: i64) -> bool {
    let marks = model_comment_marks(document, id);
    let parts: HashSet<&str> = marks.iter().map(|m| m.part.as_str()).collect();
    if parts.len() != 1 {
        return false;
    }
    let starts: Vec<&ModelCommentMark> = marks
        .iter()
        .filter(|m| m.kind == CommentMarkKind::Start)
        .collect();
    let ends: Vec<&ModelCommentMark> = marks
        .iter()
        .filter(|m| m.kind == CommentMarkKind::End)
        .collect();
    let references: Vec<&ModelCommentMark> = marks
        .iter()
        .filter(|m| m.kind == CommentMarkKind::Reference)
        .collect();
    if starts.len() != 1 || ends.len() != 1 || references.len() > 1 {
        return false;
    }
    let (start, end) = (starts[0], ends[0]);
    if start.order >= end.order {
        return false;
    }
    let Some(reference) = references.first() else {
        return end.paragraph.is_some() && end.in_run.is_none();
    };
    end.order < reference.order && reference_follows(end, reference)
}

fn thread_of(comments: &[Js], id: i64) -> Vec<i64> {
    let mut thread = vec![id];
    let mut at = 0;
    while at < thread.len() {
        let current = thread[at];
        for comment in comments {
            if let Js::Num(pid) = comment.get("parentId")
                && pid == current as f64
                && let Js::Num(cid) = comment.get("id")
                && cid.is_finite()
            {
                let cid = cid as i64;
                if !thread.contains(&cid) {
                    thread.push(cid);
                }
            }
        }
        at += 1;
    }
    thread
}

pub(crate) fn checked_projection(
    session: &Session,
    project: impl Fn() -> Result<Js>,
) -> Result<Js> {
    let built = with_crossing_fallback(session, HashSet::new(), &project)?;
    let whole = crossing_written_whole(&built);
    if whole.is_empty() {
        return Ok(built);
    }
    let comments = built.path(&["package", "document", "comments"]).items();
    let mut failed: IndexMap<i64, String> = IndexMap::new();
    for (&id, root) in &whole {
        let thread = thread_of(&comments, id);
        if thread
            .iter()
            .all(|&member| comment_range_well_formed(&built, member))
        {
            continue;
        }
        for member in thread {
            if let Some(member_root) = whole.get(&member) {
                failed.insert(member, member_root.clone());
            }
        }
        failed.insert(id, root.clone());
    }
    if failed.is_empty() {
        Ok(built)
    } else {
        let fallback_ids: HashSet<i64> = failed.keys().copied().collect();
        with_crossing_fallback(session, fallback_ids, project)
    }
}
