use super::{err, package::*};
use roxmltree::{Document, Node};
use serde::Deserialize;
const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const BODY: &str = "word/document.xml";
#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Block {
    Title {
        text: String,
    },
    Heading {
        level: u8,
        text: String,
    },
    Paragraph {
        text: String,
        #[serde(default)]
        bold: Vec<String>,
    },
    Table {
        columns: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    PageBreak,
}
fn run(text: &str, bold: bool) -> String {
    let b = if bold { "<w:b/>" } else { "" };
    let content = text
        .split('\n')
        .map(escape)
        .collect::<Vec<_>>()
        .join("</w:t><w:br/><w:t xml:space=\"preserve\">");
    format!(r#"<w:r><w:rPr>{b}</w:rPr><w:t xml:space="preserve">{content}</w:t></w:r>"#)
}
fn para(style: &str, runs: &str) -> String {
    format!(r#"<w:p><w:pPr><w:pStyle w:val="{style}"/></w:pPr>{runs}</w:p>"#)
}
fn table(columns: &[String], rows: &[Vec<String>]) -> Result<String, String> {
    let n = columns.len();
    if !(1..=32).contains(&n) || rows.iter().any(|r| r.len() != n) {
        return Err("A table needs 1–32 headers and matching rows".into());
    }
    let width = 9000 / n;
    let borders = ["top", "bottom", "left", "right", "insideH", "insideV"]
        .map(|side| format!(r#"<w:{side} w:val="single" w:sz="4" w:color="C7D6E0"/>"#))
        .join("");
    let mut s = format!(
        r#"<w:tbl><w:tblPr><w:tblW w:type="dxa" w:w="9000"/><w:tblBorders>{borders}</w:tblBorders><w:tblCellMar><w:top w:w="75" w:type="dxa"/><w:left w:w="100" w:type="dxa"/><w:bottom w:w="75" w:type="dxa"/><w:right w:w="100" w:type="dxa"/></w:tblCellMar></w:tblPr><w:tblGrid>{}</w:tblGrid>"#,
        format!(r#"<w:gridCol w:w="{width}"/>"#).repeat(n)
    );
    for (i, row) in std::iter::once(columns)
        .chain(rows.iter().map(Vec::as_slice))
        .enumerate()
    {
        s.push_str(if i == 0 {
            "<w:tr><w:trPr><w:tblHeader/></w:trPr>"
        } else {
            "<w:tr>"
        });
        let fill = if i == 0 {
            "D9EAF1"
        } else if i % 2 == 0 {
            "F4F8FA"
        } else {
            "FFFFFF"
        };
        for cell in row {
            s.push_str(&format!(r#"<w:tc><w:tcPr><w:tcW w:type="dxa" w:w="{width}"/><w:shd w:fill="{fill}"/></w:tcPr>{}</w:tc>"#,para("Cell",&run(cell,i==0))));
        }
        s.push_str("</w:tr>");
    }
    Ok(s + "</w:tbl>")
}

fn content(blocks: Vec<Block>) -> Result<String, String> {
    if blocks.is_empty() {
        return Err("Provide at least one block".into());
    }
    let mut s = String::new();
    for block in blocks {
        let xml = match block {
            Block::Title { text } => para("Title", &run(&text, false)),
            Block::Heading { level, text } if (1..=6).contains(&level) => {
                para(&format!("Heading{level}"), &run(&text, false))
            }
            Block::Heading { .. } => return Err("Heading level must be 1–6".into()),
            Block::PageBreak => r#"<w:p><w:r><w:br w:type="page"/></w:r></w:p>"#.into(),
            Block::Table { columns, rows } => table(&columns, &rows)?,
            Block::Paragraph { text, bold } => {
                let mut spans = vec![];
                for b in bold {
                    if b.is_empty() || !text.contains(&b) {
                        return Err(format!("Bold target missing: {b}"));
                    }
                    spans.extend(text.match_indices(&b).map(|(i, v)| (i, i + v.len())));
                }
                spans.sort_unstable();
                let mut runs = String::new();
                let mut at = 0;
                for (i, j) in spans {
                    if i < at {
                        return Err("Overlapping bold targets".into());
                    }
                    if i > at {
                        runs.push_str(&run(&text[at..i], false))
                    }
                    runs.push_str(&run(&text[i..j], true));
                    at = j;
                }
                if at < text.len() {
                    runs.push_str(&run(&text[at..], false))
                }
                para("Normal", &runs)
            }
        };
        s.push_str(&xml);
    }
    Ok(s)
}

fn styles() -> String {
    let mut s = format!(
        r#"<w:styles xmlns:w="{W}"><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:pPr><w:widowControl/><w:spacing w:after="130" w:line="320" w:lineRule="auto"/></w:pPr><w:rPr><w:rFonts w:ascii="Calibri" w:hAnsi="Calibri" w:eastAsia="宋体"/><w:color w:val="23374A"/><w:sz w:val="22"/></w:rPr></w:style>"#
    );
    for (id, props, size) in [
        (
            "Title",
            r#"<w:keepNext/><w:spacing w:after="260"/><w:jc w:val="center"/>"#,
            38,
        ),
        (
            "Cell",
            r#"<w:spacing w:after="0" w:line="270" w:lineRule="auto"/>"#,
            20,
        ),
        ("Footer", r#"<w:jc w:val="center"/>"#, 18),
    ] {
        let bold = if id == "Title" { "<w:b/>" } else { "" };
        s.push_str(&format!(r#"<w:style w:type="paragraph" w:styleId="{id}"><w:name w:val="{id}"/><w:basedOn w:val="Normal"/><w:pPr>{props}</w:pPr><w:rPr>{bold}<w:sz w:val="{size}"/></w:rPr></w:style>"#))
    }
    for level in 1..=6 {
        s.push_str(&format!(r#"<w:style w:type="paragraph" w:styleId="Heading{level}"><w:name w:val="heading {level}"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before="180" w:after="100"/><w:outlineLvl w:val="{}"/></w:pPr><w:rPr><w:b/><w:color w:val="12536B"/><w:sz w:val="{}"/></w:rPr></w:style>"#,level-1,if level==1{28}else{24}));
    }
    s + "</w:styles>"
}
pub fn create(blocks: Vec<Block>, footer: Option<String>) -> Result<Vec<u8>, String> {
    let mut z = Package::new();
    let mut entries = vec![
        (BODY.into(), "wordprocessingml.document.main".into()),
        ("word/styles.xml".into(), "wordprocessingml.styles".into()),
    ];
    let mut rel = vec![("styles", "styles.xml".into())];
    let foot = if let Some(t) = footer {
        z.add(
            "word/footer1.xml",
            format!(
                r#"<w:ftr xmlns:w="{W}">{}</w:ftr>"#,
                para("Footer", &run(&t, false))
            ),
        )?;
        entries.push(("word/footer1.xml".into(), "wordprocessingml.footer".into()));
        rel.push(("footer", "footer1.xml".into()));
        r#"<w:footerReference w:type="default" r:id="rId2"/>"#
    } else {
        ""
    };
    z.add("[Content_Types].xml", types(&entries))?;
    z.add("_rels/.rels", rels(&[("officeDocument", BODY.into())]))?;
    z.add("word/_rels/document.xml.rels", rels(&rel))?;
    z.add("word/styles.xml", styles())?;
    z.add(BODY,format!(r#"<w:document xmlns:w="{W}" xmlns:r="{REL}"><w:body>{}<w:sectPr>{foot}<w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1300" w:right="1453" w:bottom="1300" w:left="1453" w:header="600" w:footer="600" w:gutter="0"/></w:sectPr></w:body></w:document>"#,content(blocks)?))?;
    z.finish()
}

fn is(n: Node<'_, '_>, tag: &str) -> bool {
    n.has_tag_name((W, tag))
}
fn text(n: Node<'_, '_>) -> String {
    n.descendants()
        .filter(|e| is(*e, "t") && !e.ancestors().any(|a| is(a, "del") || is(a, "moveFrom")))
        .filter_map(|e| e.text())
        .collect()
}
fn body<'a>(doc: &'a Document<'a>) -> Result<Node<'a, 'a>, String> {
    doc.descendants()
        .find(|n| is(*n, "body"))
        .ok_or_else(|| "Word body missing".into())
}
pub fn insert(bytes: &[u8], blocks: Vec<Block>, after: Option<&str>) -> Result<Vec<u8>, String> {
    let mut original = open(bytes)?;
    let mut source = xml(&mut original, BODY)?;
    let doc = Document::parse(&source).map_err(err)?;
    let parent = body(&doc)?;
    let at = if let Some(key) = after {
        let mut found = parent.children().filter(|n| is(*n, "p") && text(*n) == key);
        let node = found
            .next()
            .ok_or("Expected an exact top-level anchor paragraph")?;
        if found.next().is_some() {
            return Err("Ambiguous insertion anchor".into());
        }
        node.range().end
    } else if let Some(n) = parent.children().find(|n| is(*n, "sectPr")) {
        n.range().start
    } else {
        parent.range().start + source[parent.range()].rfind("</").ok_or("Empty body")?
    };
    if parent.lookup_namespace_uri(Some("w")) != Some(W) {
        return Err("Unsupported Word namespace for block insertion".into());
    }
    source.insert_str(at, &content(blocks)?);
    let mut out = Package::new();
    out.copy_except(&mut original, BODY)?;
    out.add(BODY, &source)?;
    out.finish()
}
