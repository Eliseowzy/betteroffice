//! Port of `packages/docx/src/yrs/tableUnavailable.ts`.

use std::collections::HashSet;

use indexmap::IndexSet;

use crate::js::{Js, Marks, Result, SaveError};
use crate::session::Session;

const TABLE_UNAVAILABLE: &str = "a table is unavailable after a concurrent undo: redo on the collaborator who undid, or delete the table";

#[derive(Clone)]
struct GateMark {
    version: String,
    roots: HashSet<String>,
}

thread_local! {
    static GATED: Marks<GateMark> = Marks::new();
}

pub(crate) fn is_unavailable_table_payload(payload: &Js) -> bool {
    !(payload.has("tblPr") && payload.has("grid") && payload.has("rows"))
}

pub(crate) fn table_unavailable_error() -> SaveError {
    SaveError::table_unavailable(TABLE_UNAVAILABLE)
}

pub(crate) fn saved_root_stories(session: &Session, document: &Js) -> Result<Vec<String>> {
    let pkg = document.get("package");
    let mut roots = IndexSet::new();
    roots.insert("body".to_owned());
    for entries in [pkg.get("headers"), pkg.get("footers")] {
        for (r_id, _) in entries.map_entries() {
            roots.insert(session.header_footer_story(&r_id));
        }
    }
    for note in pkg.get("footnotes").items() {
        roots.insert(format!("fn:{}", crate::js::to_js_string(&note.get("id"))));
    }
    for note in pkg.get("endnotes").items() {
        roots.insert(format!("en:{}", crate::js::to_js_string(&note.get("id"))));
    }
    for comment in session.list_comments()?.items() {
        roots.insert(format!(
            "comment:{}",
            crate::js::to_js_string(&comment.get("id"))
        ));
    }
    Ok(roots.into_iter().collect())
}

pub(crate) fn refuse_unavailable_tables(session: &Session, document: &Js) -> Result<Vec<String>> {
    let roots = saved_root_stories(session, document)?;
    let version = session.version();
    let already_passed = GATED.with(|marks| {
        marks.get(document).is_some_and(|mark| {
            mark.version == version && roots.iter().all(|r| mark.roots.contains(r))
        })
    });
    if already_passed {
        return Ok(roots);
    }
    let found = session.unavailable_tables_from(&roots)?;
    if found.is_null() {
        return Err(table_unavailable_error());
    }
    if !found.is_empty() {
        return Err(table_unavailable_error());
    }
    let set: HashSet<String> = roots.iter().cloned().collect();
    GATED.with(|marks| {
        marks.set(
            document,
            GateMark {
                version,
                roots: set,
            },
        )
    });
    Ok(roots)
}

pub(crate) fn mark_gated(session: &Session, document: &Js, roots: &[String]) {
    let version = session.version();
    let set: HashSet<String> = roots.iter().cloned().collect();
    GATED.with(|marks| {
        marks.set(
            document,
            GateMark {
                version,
                roots: set,
            },
        )
    });
}

pub(crate) fn prune_gated() {
    GATED.with(Marks::clear);
}
