//! Text laid out before a legacy (compatibilityMode < 15) page-anchored float
//! on the same page wraps beside it, and the float's first fragment shares the
//! page's body budget with that text (fixtures/table-split-bands, Word 16.114
//! PDF exports of the continuation and rows tables after N short paragraphs).

use docx_edit::{EngineSession, seed_from_docx};
use serde_json::{Value, json};

const FONT: &[u8] = include_bytes!("../../ooxml-text/tests/fonts/LiberationSans-Regular.ttf");
const PT_PER_PX: f64 = 0.75;

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/table-split-bands")
            .join(format!("{name}.docx")),
    )
    .unwrap()
}

fn display(bytes: &[u8]) -> Value {
    docx_layout::with_private_measure_fonts(|| {
        let font = docx_layout::register_measure_font(FONT).unwrap();
        let engine = EngineSession::new(78911);
        seed_from_docx(engine.doc(), bytes).unwrap();
        let package = docx_parse::parse_docx_s9_wire(bytes, Default::default())
            .unwrap()
            .document
            .package;
        let chain = json!([font]);
        let request = json!({
            "bodyStory": "body", "renderEnv": {},
            "regions": {
                "sections": [{"properties": package.document.final_section_properties}],
                "settings": package.settings
            },
            "measurement": {
                "fontChains": {
                    "arial|0|0": chain, "calibri|0|0": chain, "calibri light|0|0": chain,
                    "cambria|0|0": chain, "times new roman|0|0": chain
                },
                "defaults": {"fontFamily": "Arial", "fontSize": 11},
                "authoritativeShaping": true
            }
        });
        let layout = engine
            .layout_document_with_regions_json(&request.to_string())
            .unwrap();
        serde_json::from_str(&engine.build_display_list_json(&layout).unwrap()).unwrap()
    })
}

fn walk<'a>(primitive: &'a Value, out: &mut Vec<&'a Value>) {
    out.push(primitive);
    for child in primitive["children"].as_array().into_iter().flatten() {
        walk(child, out);
    }
}

fn primitives(page: &Value) -> Vec<&Value> {
    let mut out = Vec::new();
    for primitive in page["primitives"].as_array().into_iter().flatten() {
        walk(primitive, &mut out);
    }
    out
}

/// (page, baseline pt, x pt) of the painted line starting with `text`.
fn line_at(display: &Value, text: &str) -> (usize, f64, f64) {
    for (index, page) in display["pages"].as_array().unwrap().iter().enumerate() {
        let mut chars: Vec<(f64, f64, &str)> = primitives(page)
            .into_iter()
            .filter_map(|p| {
                Some((
                    p["baselineY"].as_f64()?,
                    p["x"].as_f64()?,
                    p["text"].as_str()?,
                ))
            })
            .collect();
        chars.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        let mut i = 0;
        while i < chars.len() {
            let (y, x, _) = chars[i];
            let mut joined = String::new();
            let mut j = i;
            while j < chars.len() && (chars[j].0 - y).abs() < 0.01 && chars[j].1 >= x {
                joined.push_str(chars[j].2);
                j += 1;
            }
            if joined.starts_with(text) {
                return (index, y * PT_PER_PX, x * PT_PER_PX);
            }
            // Next glyph run on this baseline (another column) or the next line.
            i += chars[i..j]
                .windows(2)
                .position(|w| w[1].1 - w[0].1 > 40.0)
                .map_or(j - i, |gap| gap + 1);
        }
    }
    panic!("no painted line {text:?}")
}

fn assert_line(display: &Value, text: &str, page: usize, y: f64, x: Option<f64>) {
    let (p, ly, lx) = line_at(display, text);
    assert_eq!(
        p,
        page,
        "{text:?} on page {}, Word page {}",
        p + 1,
        page + 1
    );
    assert!((ly - y).abs() < 0.5, "{text:?} at {ly:.2}pt, Word {y:.2}pt");
    if let Some(x) = x {
        assert!(
            (lx - x).abs() < 0.5,
            "{text:?} at x {lx:.2}pt, Word {x:.2}pt"
        );
    }
}

#[test]
fn floating_columns_use_the_same_grid_across_the_first_border() {
    for (name, x) in [
        ("continuation-compat14", 60.0),
        ("continuation-compat15-clear", 67.68),
    ] {
        let page = display(&fixture(name));
        for (text, expected) in [("A line 01", x), ("B line 01", x + 201.6)] {
            let (_, _, actual) = line_at(&page, text);
            assert!(
                (actual - expected).abs() < 0.5,
                "{name}: {text} at {actual}"
            );
        }
    }
}

#[test]
fn text_before_a_legacy_page_float_wraps_beside_it() {
    let display = display(&fixture("continuation-6-before"));
    assert_line(&display, "pre 0", 0, 67.92, Some(57.6));
    // The float's top edge (85pt) reaches into pre1's line: it wraps too.
    assert_line(&display, "pre 1", 0, 82.56, Some(469.0));
    assert_line(&display, "pre 5", 0, 140.64, Some(469.0));
    // Body budget: top + body - the text before = 754.6 - 87.3pt.
    assert_line(&display, "A line 35", 0, 646.32, None);
    assert_line(&display, "A line 36", 1, 74.88, None);
}

#[test]
fn text_past_a_shortened_first_fragment_runs_full_width() {
    let display = display(&fixture("continuation-25-before"));
    assert_line(&display, "pre 22", 0, 387.84, Some(469.0));
    assert_line(&display, "pre 23", 0, 402.48, Some(57.6));
    assert_line(&display, "A line 18", 0, 374.4, None);
    assert_line(&display, "A line 19", 1, 74.88, None);
}

#[test]
fn a_legacy_page_float_first_fragment_splits_rows_mid_content() {
    let display = display(&fixture("rows-6-before"));
    assert_line(&display, "Row 16 first", 0, 649.92, None);
    assert_line(&display, "Row 16 second", 1, 74.88, None);
    assert_line(&display, "Row 17 first", 1, 95.52, None);
}

fn adjusted_fixture(name: &str, edit: impl FnOnce(&str) -> String) -> Vec<u8> {
    let mut parts = ooxml_opc::unzip_parts(&fixture(name)).unwrap();
    let (_, body) = parts
        .iter_mut()
        .find(|(part, _)| part == "word/document.xml")
        .unwrap();
    *body = edit(std::str::from_utf8(body).unwrap()).into_bytes();
    ooxml_opc::rezip_parts(&parts).unwrap()
}

#[test]
fn a_positive_legacy_margin_offset_wraps_as_the_equivalent_page_offset() {
    // The first 1152 twips of the 1700-twip page offset are the top margin.
    let display = display(&adjusted_fixture("continuation-6-before", |xml| {
        xml.replace(r#"w:vertAnchor="page""#, r#"w:vertAnchor="margin""#)
            .replace(r#"w:tblpY="1700""#, r#"w:tblpY="548""#)
    }));
    assert_line(&display, "pre 1", 0, 82.56, Some(469.0));
    assert_line(&display, "A line 01", 0, 102.24, Some(60.0));
    assert_line(&display, "A line 36", 1, 74.88, None);
}

#[test]
fn earlier_paragraphs_keep_the_original_wrap_band_when_wrapping_shortens_the_float() {
    let display = display(&adjusted_fixture("continuation-clipping", |xml| {
        let extra = (0..12)
            .map(|i| format!("<w:p><w:r><w:t>extra para {i}</w:t></w:r></w:p>"))
            .collect::<String>();
        xml.replacen("<w:tbl>", &format!("{extra}<w:tbl>"), 1)
    }));
    let (_, _, wrapped) = line_at(&display, "extra para 0");
    let (_, _, below) = line_at(&display, "extra para 11");
    assert!((wrapped - 469.0).abs() < 0.5 && (below - 57.6).abs() < 0.5);
}

#[test]
fn a_deep_page_offset_is_bounded_by_the_first_legal_float_fragment() {
    let display = display(&adjusted_fixture("continuation-compat15", |xml| {
        xml.replace(r#"w:tblpY="1700""#, r#"w:tblpY="8000""#)
    }));
    // Word backs the float off from the paper edge by 36 lines and two border bands.
    assert_line(&display, "A line 01", 0, 224.4, Some(67.68));
    assert_line(&display, "A line 32", 1, 74.88, Some(67.68));
}

#[test]
fn a_continued_float_row_preserves_its_minimum_height_on_the_new_page() {
    let display = display(&adjusted_fixture("continuation-compat15-clear", |xml| {
        xml.replacen(
            "<w:tr>",
            r#"<w:tr><w:trPr><w:trHeight w:val="6400" w:hRule="atLeast"/></w:trPr>"#,
            1,
        )
    }));
    let (page, resumed, _) = line_at(&display, "A line 40");
    let (next_page, following, _) = line_at(&display, "NEXT ROW A");
    assert_eq!((page, next_page), (1, 1));
    // The 18 remaining lines only occupy 288pt. A 320pt minimum and
    // one 4.5pt border band separate the two first baselines.
    assert!(
        (following - resumed - 324.5).abs() < 0.5,
        "{resumed} -> {following}"
    );
}
