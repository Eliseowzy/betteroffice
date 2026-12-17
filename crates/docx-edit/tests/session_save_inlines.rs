use std::collections::BTreeMap;
use std::sync::Arc;

use docx_edit::save::session::SessionSaveOptions;
use docx_edit::session::{EditSessionCore, Host};
use serde_json::Value;

const NS: &str = concat!(
    r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" "#,
    r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" "#,
    r#"xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#
);
const UNTOUCHED: &str = r#"<w:p w14:paraId="1A000099"><w:r><w:t>Untouched tail</w:t></w:r></w:p>"#;
const SECTION: &str = r#"<w:sectPr><w:pgSz w:w="12240" w:h="15840"/></w:sectPr>"#;

fn package(body: &str, rels: &str) -> Vec<u8> {
    let parts = [
        (
            "[Content_Types].xml",
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#.to_owned(),
        ),
        (
            "_rels/.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#.to_owned(),
        ),
        (
            "word/_rels/document.xml.rels",
            format!(
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rels}</Relationships>"#
            ),
        ),
        (
            "word/document.xml",
            format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document {NS}><w:body>{body}{UNTOUCHED}{SECTION}</w:body></w:document>"#
            ),
        ),
    ];
    ooxml_opc::rezip_parts(
        &parts
            .into_iter()
            .map(|(path, xml)| (path.to_owned(), xml.into_bytes()))
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

fn open(bytes: &[u8]) -> EditSessionCore {
    let host = Host::new(Arc::new(|| 0), Arc::new(|| 7), Arc::new(|| 0.0));
    let session = EditSessionCore::new(7, host);
    session.seed_from_docx(bytes, None).unwrap();
    session
}

fn paragraph_list(session: &EditSessionCore) -> Vec<(String, String)> {
    let value: Value = serde_json::from_str(&session.paragraphs("body").unwrap()).unwrap();
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["paraId"].as_str().unwrap().to_owned(),
                entry["text"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

fn xml_parts(bytes: &[u8]) -> BTreeMap<String, String> {
    ooxml_opc::unzip_parts(bytes)
        .unwrap()
        .into_iter()
        .map(|(name, data)| (name, String::from_utf8(data).unwrap()))
        .collect()
}

#[test]
fn saves_inserted_page_break_and_leading_source_breaks() {
    let body = concat!(
        r#"<w:p w14:paraId="1A000001"><w:r><w:t>First paragraph</w:t></w:r></w:p>"#,
        r#"<w:p w14:paraId="1A000002"><w:r><w:br w:type="page"/><w:t>After break</w:t></w:r></w:p>"#,
        r#"<w:p w14:paraId="1A000003"><w:r><w:lastRenderedPageBreak/><w:t>Rendered break</w:t></w:r></w:p>"#,
    );
    let session = open(&package(body, ""));
    let paragraphs = paragraph_list(&session);
    let p0 = &paragraphs[0].0;
    let p1 = &paragraphs[1].0;
    let p2 = &paragraphs[2].0;

    session.insert_page_break("body", p0, 5).unwrap();
    session
        .insert_text("body", p1, 0, "Edited ", None, None)
        .unwrap();
    session
        .insert_text("body", p2, 0, "Also ", None, None)
        .unwrap();

    let saved = session.save_docx(&SessionSaveOptions::default()).unwrap();
    let parts = xml_parts(&saved.bytes);
    let doc = &parts["word/document.xml"];
    assert!(doc.contains(UNTOUCHED));
    assert!(doc.contains(r#"<w:br w:type="page"/>"#));
    assert!(doc.contains("Edited After break"));
    assert!(doc.contains("Also Rendered break"));

    let reopened = open(&saved.bytes);
    let texts: Vec<_> = paragraph_list(&reopened)
        .into_iter()
        .map(|(_, text)| text)
        .collect();
    assert!(texts.iter().any(|t| t == "Edited After break"));
    assert!(texts.iter().any(|t| t == "Also Rendered break"));
}

#[test]
fn saves_bookmarks_splitting_runs_with_carets_and_surrogate_pairs() {
    let body = concat!(
        r#"<w:p w14:paraId="1A000010">"#,
        r#"<w:r><w:t xml:space="preserve">Hi 😀 </w:t></w:r>"#,
        r#"<w:bookmarkStart w:id="3" w:name="rangeMark"/>"#,
        r#"<w:r><w:t>target</w:t></w:r>"#,
        r#"<w:bookmarkEnd w:id="3"/>"#,
        r#"<w:bookmarkStart w:id="4" w:name="caretMark"/>"#,
        r#"<w:bookmarkEnd w:id="4"/>"#,
        r#"<w:r><w:t xml:space="preserve"> end</w:t></w:r>"#,
        r#"</w:p>"#,
    );
    let session = open(&package(body, ""));
    let p0 = &paragraph_list(&session)[0].0;

    session
        .insert_text("body", p0, 0, "Prefix ", None, None)
        .unwrap();

    let saved = session.save_docx(&SessionSaveOptions::default()).unwrap();
    let parts = xml_parts(&saved.bytes);
    let doc = &parts["word/document.xml"];
    assert!(doc.contains(UNTOUCHED));
    assert!(doc.contains(r#"<w:bookmarkStart w:id="3" w:name="rangeMark"/>"#));
    assert!(doc.contains(r#"<w:bookmarkEnd w:id="3"/>"#));
    assert!(doc.contains(r#"<w:bookmarkStart w:id="4" w:name="caretMark"/>"#));
    assert!(doc.contains(r#"<w:bookmarkEnd w:id="4"/>"#));
    let start_pos = doc.find(r#"w:name="rangeMark""#).unwrap();
    let target_pos = doc.find("target").unwrap();
    let end_pos = doc.find(r#"<w:bookmarkEnd w:id="3"/>"#).unwrap();
    let caret_start = doc.find(r#"w:name="caretMark""#).unwrap();
    let caret_end = doc.find(r#"<w:bookmarkEnd w:id="4"/>"#).unwrap();
    assert!(start_pos < target_pos && target_pos < end_pos);
    assert!(end_pos < caret_start && caret_start < caret_end);
}

#[test]
fn saves_existing_and_new_external_and_anchor_hyperlinks() {
    let rels = r#"<Relationship Id="rIdLink" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://initial.example/" TargetMode="External"/>"#;
    let body = concat!(
        r#"<w:p w14:paraId="1A000020">"#,
        r#"<w:r><w:t xml:space="preserve">Visit </w:t></w:r>"#,
        r#"<w:hyperlink r:id="rIdLink" w:tooltip="Init"><w:r><w:t>site</w:t></w:r></w:hyperlink>"#,
        r#"<w:r><w:t xml:space="preserve"> and new anchor</w:t></w:r>"#,
        r#"</w:p>"#,
    );
    let session = open(&package(body, rels));
    let p0 = &paragraph_list(&session)[0].0;

    session.insert_text("body", p0, 8, "s", None, None).unwrap();
    session
        .toggle_mark("body", p0, 16, p0, 19, r#"{"type":"bold"}"#, None, None)
        .unwrap();
    session
        .set_hyperlink(
            "body",
            p0,
            16,
            p0,
            19,
            r#"{"href":"https://added.example/","tooltip":"Added"}"#,
            None,
            None,
        )
        .unwrap();
    session
        .set_hyperlink("body", p0, 20, p0, 26, r##"{"href":"#dest"}"##, None, None)
        .unwrap();

    let saved = session.save_docx(&SessionSaveOptions::default()).unwrap();
    let parts = xml_parts(&saved.bytes);
    let doc = &parts["word/document.xml"];
    let saved_rels = &parts["word/_rels/document.xml.rels"];
    assert!(doc.contains(UNTOUCHED));
    assert!(doc.contains(r#"w:anchor="dest""#));
    assert!(doc.contains(r#"w:tooltip="Added""#));
    assert!(saved_rels.contains("https://initial.example/"));
    assert!(saved_rels.contains("https://added.example/"));
}

#[test]
fn saves_suggested_deletion_inside_a_hyperlink() {
    let body = concat!(
        r#"<w:p w14:paraId="1A000030">"#,
        r#"<w:hyperlink w:anchor="dest"><w:r><w:t>link</w:t></w:r></w:hyperlink>"#,
        r#"</w:p>"#,
    );
    let session = open(&package(body, ""));
    let p0 = &paragraph_list(&session)[0].0;
    session
        .delete_range(
            "body",
            p0,
            0,
            p0,
            4,
            Some("Reviewer".to_owned()),
            Some("2026-01-01T00:00:00Z".to_owned()),
        )
        .unwrap();

    let saved = session.save_docx(&SessionSaveOptions::default()).unwrap();
    let parts = xml_parts(&saved.bytes);
    let doc = &parts["word/document.xml"];
    assert!(doc.contains(UNTOUCHED));
    assert!(doc.contains(
        r#"<w:del w:id="1" w:author="Reviewer" w:date="2026-01-01T00:00:00Z"><w:hyperlink w:anchor="dest"><w:r><w:delText>link</w:delText></w:r></w:hyperlink></w:del>"#
    ));
}

#[test]
fn saves_edits_beside_inline_image_and_preserves_media() {
    let body = concat!(
        r#"<w:p w14:paraId="1A000040"><w:r><w:t xml:space="preserve">Before </w:t></w:r>"#,
        r#"<w:r><w:drawing><wp:inline><wp:extent cx="9525" cy="9525"/><wp:docPr id="9" name="Pic"/>"#,
        r#"<a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">"#,
        r#"<pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:blipFill><a:blip r:embed="rIdImg"/></pic:blipFill></pic:pic>"#,
        r#"</a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#,
    );
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x04\0\0\0\xb5\x1c\x0c\x02\0\0\0\x0bIDAT\x78\xda\x63\x64\xf8\x0f\0\x01\x05\x01\x01\x27\x18\xe3\x66\0\0\0\0IEND\xae\x42\x60\x82";
    let ns_img = concat!(
        r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" "#,
        r#"xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" "#,
        r#"xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" "#,
        r#"xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" "#,
        r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main""#
    );
    let bytes = ooxml_opc::rezip_parts(&[
        (
            "[Content_Types].xml".to_owned(),
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Default Extension="png" ContentType="image/png"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#.as_bytes().to_vec(),
        ),
        (
            "_rels/.rels".to_owned(),
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#.as_bytes().to_vec(),
        ),
        (
            "word/_rels/document.xml.rels".to_owned(),
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdImg" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/image.png"/></Relationships>"#.as_bytes().to_vec(),
        ),
        (
            "word/document.xml".to_owned(),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document {ns_img}><w:body>{body}{UNTOUCHED}{SECTION}</w:body></w:document>"#
            )
            .into_bytes(),
        ),
        ("word/media/image.png".to_owned(), png.to_vec()),
    ])
    .unwrap();

    let session = open(&bytes);
    let p0 = &paragraph_list(&session)[0].0;
    session
        .insert_text("body", p0, 0, "Edited ", None, None)
        .unwrap();

    let saved = session.save_docx(&SessionSaveOptions::default()).unwrap();
    let unzipped: BTreeMap<String, Vec<u8>> = ooxml_opc::unzip_parts(&saved.bytes)
        .unwrap()
        .into_iter()
        .collect();
    let doc = String::from_utf8(unzipped["word/document.xml"].clone()).unwrap();
    assert!(doc.contains("Edited Before "));
    assert!(doc.contains(r#"r:embed="rIdImg""#));
    assert!(doc.contains(UNTOUCHED));
    assert_eq!(unzipped["word/media/image.png"], png);
}

#[test]
fn saves_edits_beside_property_changes_and_moves() {
    let body = concat!(
        r#"<w:p w14:paraId="1A000050">"#,
        r#"<w:pPr><w:jc w:val="center"/><w:pPrChange w:id="10" w:author="Source" w:date="2026-01-01T00:00:00Z"><w:pPr><w:jc w:val="left"/></w:pPr></w:pPrChange></w:pPr>"#,
        r#"<w:r><w:rPr><w:b/><w:rPrChange w:id="11" w:author="Source" w:date="2026-01-01T00:00:00Z"><w:rPr/></w:rPrChange></w:rPr><w:t xml:space="preserve">Bold </w:t></w:r>"#,
        r#"<w:moveFrom w:id="12" w:author="Source" w:date="2026-01-01T00:00:00Z"><w:r><w:delText>Gone</w:delText></w:r></w:moveFrom>"#,
        r#"<w:moveTo w:id="13" w:author="Source" w:date="2026-01-01T00:00:00Z"><w:r><w:t>Here</w:t></w:r></w:moveTo>"#,
        r#"</w:p>"#,
    );
    let session = open(&package(body, ""));
    let p0 = &paragraph_list(&session)[0].0;
    session
        .insert_text("body", p0, 0, "Prefix ", None, None)
        .unwrap();

    let saved = session.save_docx(&SessionSaveOptions::default()).unwrap();
    let doc = &xml_parts(&saved.bytes)["word/document.xml"];
    assert!(doc.contains("Prefix "), "{doc}");
    assert!(doc.contains("<w:pPrChange "), "{doc}");
    assert!(doc.contains("<w:rPrChange "), "{doc}");
    assert!(doc.contains("<w:moveFrom "), "{doc}");
    assert!(doc.contains("<w:moveTo "), "{doc}");
    assert!(doc.contains(UNTOUCHED));
}

#[test]
fn saves_edits_beside_inline_math() {
    let body = concat!(
        r#"<w:p w14:paraId="1A000051"><w:r><w:t xml:space="preserve">Eq: </w:t></w:r>"#,
        r#"<m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:r><m:t>x+1</m:t></m:r></m:oMath></w:p>"#,
    );
    let session = open(&package(body, ""));
    let p0 = &paragraph_list(&session)[0].0;
    session
        .insert_text("body", p0, 0, "See ", None, None)
        .unwrap();

    let saved = session.save_docx(&SessionSaveOptions::default()).unwrap();
    let doc = &xml_parts(&saved.bytes)["word/document.xml"];
    assert!(doc.contains("See Eq: "), "{doc}");
    assert!(doc.contains("oMath"), "{doc}");
    assert!(doc.contains(UNTOUCHED));
}

#[test]
fn text_in_a_break_only_paragraph_keeps_the_break_before_the_new_text() {
    for kind in ["page", "column"] {
        let run = format!(
            r#"<w:r w:rsidR="00123456"><w:rPr><w:b/></w:rPr><w:br w:type="{kind}"/></w:r>"#
        );
        let body = format!(r#"<w:p w14:paraId="1A000014">{run}</w:p>"#);
        let session = open(&package(&body, ""));
        session
            .insert_text("body", "1A000014", 0, "New", None, None)
            .unwrap();
        let saved = session.save_docx(&SessionSaveOptions::default()).unwrap();
        let parts = xml_parts(&saved.bytes);
        let doc = &parts["word/document.xml"];
        // Explicit column breaks are represented as story atoms. They retain their
        // break type through the model writer. A zero-width page break keeps its run.
        let expected = if kind == "page" {
            run
        } else {
            r#"<w:br w:type="column"/>"#.to_owned()
        };
        assert!(
            doc.find(&expected).unwrap() < doc.find("New").unwrap(),
            "{doc}"
        );
        assert_eq!(doc.matches("<w:br ").count(), 1);
        assert!(!doc.contains("lastRenderedPageBreak"));
    }
}

#[test]
fn leading_text_insert_keeps_bookmarks_and_source_paragraph_properties() {
    let start = r#"<w:bookmarkStart w:id="1" w:name="title"/>"#;
    let end = r#"<w:bookmarkEnd w:id="1"/>"#;
    for before in [true, false] {
        let (head, tail) = if before { (end, "") } else { ("", end) };
        let body = format!(
            r#"<w:p w14:paraId="1A000015"><w:pPr><w:kinsoku/><w:wordWrap/></w:pPr>{start}{head}<w:r><w:t>abc</w:t></w:r>{tail}</w:p>"#
        );
        let session = open(&package(&body, ""));
        session
            .insert_text("body", "1A000015", 0, "X", None, None)
            .unwrap();
        let saved = session.save_docx(&SessionSaveOptions::default()).unwrap();
        let parts = xml_parts(&saved.bytes);
        let doc = &parts["word/document.xml"];
        assert!(doc.contains(&body.replace("abc", "Xabc")), "{doc}");
    }
}
