use docx_edit::{EngineSession, seed_from_docx};
use serde_json::{Value, json};

#[allow(dead_code)]
#[path = "support/structured_fixture.rs"]
mod fixture;

const ONE_ROW: &[u8] = include_bytes!("fixtures/grid-line-rules/one-row.docx");
const TWO_ROWS: &[u8] = include_bytes!("fixtures/grid-line-rules/two-rows.docx");

fn render(bytes: &[u8]) -> Value {
    let serif = docx_layout::register_measure_font(include_bytes!(
        "../../../packages/fonts/assets/LiberationSerif-Regular.ttf"
    ))
    .unwrap();
    let calibri = docx_layout::register_measure_font(include_bytes!(
        "../../../packages/fonts/assets/Carlito-Regular.ttf"
    ))
    .unwrap();
    let package = docx_parse::parse_docx_s9_wire(bytes, Default::default())
        .unwrap()
        .document
        .package;
    let engine = EngineSession::new(76402);
    seed_from_docx(engine.doc(), bytes).unwrap();
    serde_json::from_str(
        &engine
            .layout_document_with_regions_json(
                &json!({
                    "bodyStory": "body", "renderEnv": {},
                    "regions": {"sections": [{"properties": package.document.final_section_properties}], "settings": package.settings},
                    "measurement": {"fontChains": {"times new roman|0|0": [serif], "calibri|0|0": [calibri]}, "defaults": {"fontFamily": "Times New Roman", "fontSize": 12}}
                })
                .to_string(),
            )
            .unwrap(),
    )
    .unwrap()
}

fn heights(output: &Value) -> Vec<(String, f64)> {
    output["layout"]["pages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|page| page["fragments"].as_array().unwrap())
        .map(|fragment| {
            let tag: String = fragment["resolvedLines"][0]["segments"][0]["text"]
                .as_str()
                .unwrap()
                .chars()
                .take(3)
                .collect();
            (tag, fragment["height"].as_f64().unwrap() * 0.75)
        })
        .collect()
}

fn word_pitch(fixture: &str, tag: &str) -> f64 {
    let baseline: Value =
        serde_json::from_str(include_str!("fixtures/grid-line-rules/word.json")).unwrap();
    let ys: Vec<f64> = baseline[fixture][0]["lines"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|line| line["text"].as_str().unwrap().starts_with(tag))
        .map(|line| line["y"].as_f64().unwrap())
        .collect();
    assert_eq!(ys.len(), 3, "{fixture}: {tag}");
    (ys[2] - ys[0]) / 2.0
}

#[test]
fn grid_line_heights_match_word() {
    for (fixture, bytes) in [("one-row", ONE_ROW), ("two-rows", TWO_ROWS)] {
        let measured = heights(&render(bytes));
        assert_eq!(measured.len(), 6, "{fixture}");
        for (tag, height) in measured {
            let expected = 3.0 * word_pitch(fixture, &tag);
            assert!(
                (height - expected).abs() < 1.0,
                "{fixture} {tag}: {height}pt != Word {expected}pt"
            );
        }
    }
}

#[test]
fn character_tracking_and_paragraph_pitch_have_separate_opt_outs() {
    let off = r#"<w:snapToGrid w:val="0"/>"#;
    for (grid, expected) in [("lines", 13.42), ("linesAndChars", 18.0)] {
        for (paragraph, pitch) in [("", expected), (off, 13.42)] {
            let body = format!(
                r#"<w:p><w:pPr>{paragraph}<w:spacing w:after="0" w:line="240" w:lineRule="auto"/><w:rPr>{off}</w:rPr></w:pPr>
                <w:r><w:rPr>{off}<w:rFonts w:ascii="Calibri"/><w:sz w:val="22"/></w:rPr><w:t>One</w:t></w:r></w:p>
                <w:sectPr><w:docGrid w:type="{grid}" w:charSpace="512" w:linePitch="360"/></w:sectPr>"#
            );
            let actual = heights(&render(&fixture::Package::new(&body).bytes()))[0].1;
            assert!(
                (actual - pitch).abs() < 0.02,
                "{grid} {paragraph}: {actual}"
            );
        }
    }
}

#[test]
fn word_grid_line_rules_and_page_boundary() {
    let rows = [
        ("auto", 240, 22, true, 18.0),
        ("auto", 360, 22, true, 27.0),
        ("exact", 300, 22, true, 15.0),
        ("atLeast", 200, 22, true, 18.0),
        ("atLeast", 0, 22, true, 13.42),
        ("auto", 240, 32, true, 36.0),
        ("auto", 240, 22, false, 13.42),
        ("auto", 480, 22, true, 36.0),
    ];
    let mut body = String::new();
    for (rule, line, size, snap, _) in rows {
        let grid = if snap {
            ""
        } else {
            r#"<w:snapToGrid w:val="0"/>"#
        };
        body.push_str(&format!(
            r#"<w:p><w:pPr>{grid}<w:spacing w:after="0" w:line="{line}" w:lineRule="{rule}"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="Calibri"/><w:sz w:val="{size}"/></w:rPr><w:t>{rule}</w:t></w:r></w:p>"#
        ));
    }
    body.push_str(r#"<w:sectPr><w:pgSz w:w="12240" w:h="5720"/><w:pgMar w:top="1440" w:bottom="1440" w:left="1440" w:right="1440"/><w:docGrid w:type="lines" w:linePitch="360"/></w:sectPr>"#);
    let output = render(&fixture::Package::new(&body).bytes());
    let measured = heights(&output);
    assert_eq!(measured.len(), rows.len());
    for ((_, actual), (rule, line, _, _, expected)) in measured.iter().zip(rows) {
        assert!(
            (actual - expected).abs() < 0.02,
            "{rule} {line}: {actual}pt != {expected}pt"
        );
    }
    let pages = output["layout"]["pages"].as_array().unwrap();
    assert_eq!(pages.len(), 2);
    assert_eq!(pages[0]["fragments"].as_array().unwrap().len(), 7);
}

#[test]
fn break_only_lines_follow_the_break_run_size() {
    for (size, expected) in [(22, 12.64), (28, 16.2), (56, 32.2)] {
        let body = format!(
            r#"<w:p><w:pPr><w:spacing w:line="240" w:lineRule="auto"/><w:rPr><w:sz w:val="28"/></w:rPr></w:pPr><w:r><w:rPr><w:sz w:val="{size}"/></w:rPr><w:br/></w:r><w:r><w:rPr><w:sz w:val="28"/></w:rPr><w:t>After</w:t></w:r></w:p>"#
        );
        let output = render(&fixture::Package::new(&body).bytes());
        let lines = output["measured"][0]["measure"]["lines"]
            .as_array()
            .unwrap();
        assert_eq!(lines.len(), 2);
        let after = lines[1]["lineHeight"].as_f64().unwrap() * 0.75;
        assert!((after - 16.2).abs() < 0.15);
        let height = lines[0]["lineHeight"].as_f64().unwrap() * 0.75;
        assert!(
            (height - expected).abs() < 0.15,
            "{size}: {height}pt != {expected}pt"
        );
    }
}
