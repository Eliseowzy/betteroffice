//! Lays a .docx out with the engine and prints every painted character's position, in
//! points from the page's top-left, for comparing with Word's PDF export.
//!
//!   cargo run -p betteroffice-docx-edit --example layout_chars -- IN.docx FONTS.json > chars.json
//!
//! FONTS.json maps engine font-chain keys ("family|bold|italic", lowercase family) to font
//! files (tools/word-parity/fonts.py builds it from Word's own fonts). A key with no exact
//! face falls back to the family's regular face, then to the face Word substitutes, then to
//! FALLBACK_KEY; every fallback is listed under "fontFallbacks" so a font difference is never
//! mistaken for a layout one.
//!
//! Output: {"pages": [{"width", "height", "chars": [{"t", "x", "y", "s"}]}],
//! "fontFallbacks": {key: used}}. Header and footer text is included.
use std::collections::HashMap;

use docx_edit::{EngineSession, seed_from_docx};
use serde_json::{Map, Value, json};

const FALLBACK_KEY: &str = "times new roman|0|0";
const PT_PER_PX: f64 = 0.75;

fn main() {
    let mut args = std::env::args().skip(1);
    let (Some(docx), Some(fonts)) = (args.next(), args.next()) else {
        eprintln!("usage: layout_chars IN.docx FONTS.json");
        std::process::exit(2);
    };
    let bytes = std::fs::read(&docx).expect("read docx");
    let font_files: HashMap<String, String> =
        serde_json::from_str(&std::fs::read_to_string(&fonts).expect("read fonts"))
            .expect("fonts json");

    let (envelope, parts) = docx_parse::parse_docx_s9_wire_parts_with_limits(
        &bytes,
        Default::default(),
        &Default::default(),
    )
    .expect("parse docx");
    let embedded = embedded_faces(&parts);
    drop(parts);
    let package = envelope.document.package;
    let model = serde_json::to_value(&package).expect("package");
    let engine = EngineSession::new(7);
    seed_from_docx(engine.doc(), &bytes).expect("seed docx");
    let mut request = docx_edit::layout_request::region_layout_request(&model, 24.0);
    request["measurement"] = docx_edit::layout_request::measurement(&model);
    if let Ok(family) = std::env::var("WORD_PARITY_DEFAULT_FAMILY") {
        request["measurement"]["defaults"]["fontFamily"] = json!(family);
    }
    let request_text = request.to_string();
    let requirements: Vec<Value> = match engine.layout_font_requirements_json(&request_text) {
        Ok(text) => serde_json::from_str(&text).expect("requirements json"),
        Err(e) => {
            let message = format!("{e:?}");
            // point at the request field the engine refused
            let column = message
                .rsplit("column ")
                .next()
                .and_then(|c| {
                    c.trim_end_matches(|ch: char| !ch.is_ascii_digit())
                        .parse::<usize>()
                        .ok()
                })
                .unwrap_or(0);
            let from = column.saturating_sub(160).min(request_text.len());
            let to = (column + 40).min(request_text.len());
            panic!(
                "font requirements: {message}\n  near: {}",
                &request_text[from..to]
            );
        }
    };

    let mut registered: HashMap<String, u32> = HashMap::new();
    let mut register = |path: &str| -> u32 {
        if let Some(id) = registered.get(path) {
            return *id;
        }
        let data = std::fs::read(path).unwrap_or_else(|e| panic!("read {path}: {e}"));
        let id = docx_layout::register_measure_font(&data)
            .unwrap_or_else(|e| panic!("register {path}: {e:?}"));
        registered.insert(path.to_owned(), id);
        id
    };
    let mut chains = Map::new();
    let mut fallbacks = Map::new();
    for requirement in &requirements {
        let key = requirement["key"]
            .as_str()
            .expect("requirement key")
            .to_owned();
        let family = key.split('|').next().unwrap_or_default();
        let regular = format!("{family}|0|0");
        let info = package
            .font_table
            .fonts
            .iter()
            .find(|entry| entry.name.to_lowercase() == family);
        let substitute = docx_edit::layout_request::missing_face(family, info);
        let alternate = substitute.map(|name| format!("{}|0|0", name.to_lowercase()));
        let mut chain = Vec::new();
        for candidate in [key.as_str(), regular.as_str()]
            .into_iter()
            .chain(alternate.as_deref())
            .chain((family == "noto sans").then_some("arial|0|0"))
            .chain([FALLBACK_KEY])
        {
            let face = embedded.get(candidate);
            let file = font_files.get(candidate);
            if chain.is_empty() && candidate != key && (face.is_some() || file.is_some()) {
                fallbacks.insert(key.clone(), json!(candidate));
            }
            if let Some(&id) = face
                && !chain.contains(&id)
            {
                chain.push(id);
            }
            if let Some(path) = file {
                let id = register(path);
                let id = if (candidate != key && candidate != regular) || family == "helvetica" {
                    let metrics = substitute.unwrap_or(family);
                    docx_layout::register_substitute_measure_font(id, metrics)
                        .expect("substitute font")
                } else {
                    id
                };
                chain.push(id);
                break;
            }
        }
        if matches!(family, "noto sans cjk jp" | "noto serif cjk jp")
            && fallbacks.contains_key(&key)
        {
            for candidate in ["simsun|0|0", "microsoft yahei|0|0"] {
                if let Some(path) = font_files.get(candidate) {
                    chain.push(register(path));
                }
            }
        }
        assert!(!chain.is_empty(), "fallback font missing from FONTS.json");
        chains.insert(key, json!(chain));
    }
    request["measurement"]["fontChains"] = json!(chains);
    request["measurement"]["authoritativeShaping"] = json!(true);

    let layout = engine
        .layout_document_with_regions_json(&request.to_string())
        .expect("layout");
    let mut layout_value: Value = serde_json::from_str(&layout).expect("layout json");
    let mut leader_chains = request["measurement"]["fontChains"].clone();
    leader_chains["@betteroffice/fonts/leader"] = json!([]);
    layout_value["fontChains"] = leader_chains;
    let layout = layout_value.to_string();
    let display: Value = serde_json::from_str(
        &engine
            .build_display_list_json(&layout)
            .expect("display list"),
    )
    .expect("display json");

    if let Ok(path) = std::env::var("LAYOUT_CHARS_LAYOUT") {
        std::fs::write(path, &layout).expect("write layout dump");
    }
    if let Ok(path) = std::env::var("LAYOUT_CHARS_DUMP") {
        std::fs::write(path, display.to_string()).expect("write display dump");
    }
    let mut pages = Vec::new();
    for page in display["pages"].as_array().into_iter().flatten() {
        let mut chars = Vec::new();
        let mut regions = vec![&page["primitives"]];
        for hf in ["header", "footer"] {
            regions.push(&page[hf]["primitives"]);
        }
        for area in page["noteAreas"].as_array().into_iter().flatten() {
            regions.push(&area["separatorPrimitives"]);
            regions.push(&area["primitives"]);
        }
        for primitives in regions {
            for primitive in primitives.as_array().into_iter().flatten() {
                collect(primitive, &mut chars);
            }
        }
        pages.push(json!({
            "width": page["width"].as_f64().unwrap_or(0.0) * PT_PER_PX,
            "height": page["height"].as_f64().unwrap_or(0.0) * PT_PER_PX,
            "chars": chars,
        }));
    }
    println!("{}", json!({"pages": pages, "fontFallbacks": fallbacks}));
}

fn embedded_faces(parts: &[(String, Vec<u8>)]) -> HashMap<String, u32> {
    let part = |path: &str| {
        parts
            .iter()
            .find(|(name, _)| name == path)
            .map(|(_, bytes)| bytes.as_slice())
    };
    betteroffice_fonts::embedded_font_definitions(
        "word/fontTable.xml",
        part("word/fontTable.xml").unwrap_or_default(),
        part("word/_rels/fontTable.xml.rels").unwrap_or_default(),
        part,
    )
    .into_iter()
    .filter_map(|font| {
        let id = docx_layout::register_measure_font(&font.data).ok()?;
        let key = format!(
            "{}|{}|{}",
            font.family.trim().to_lowercase(),
            u8::from(font.bold),
            u8::from(font.italic)
        );
        Some((key, id))
    })
    .collect()
}

/// Appends the characters a text or glyph-run primitive paints; containers recurse.
fn collect(primitive: &Value, chars: &mut Vec<Value>) {
    let pt = |v: &Value| (v.as_f64().unwrap_or(0.0) * PT_PER_PX * 100.0).round() / 100.0;
    if primitive["hidden"].as_bool() == Some(true) {
        return;
    }
    // A row split across pages paints its lines on both pages, clipped to each page's
    // part; only what lands inside the clip is visible.
    let clip = &primitive["paintClip"];
    let visible = |y_px: f64| match (clip["y"].as_f64(), clip["h"].as_f64()) {
        (Some(top), Some(h)) => y_px >= top && y_px <= top + h,
        _ => true,
    };
    match primitive["kind"].as_str() {
        Some("text") => {
            let size = css_size_px(primitive["font"].as_str().unwrap_or_default()) * PT_PER_PX;
            // One entry per run; x is the pen origin. Text primitives carry no per-glyph x.
            let text = primitive["text"].as_str().unwrap_or_default();
            let text = if primitive["allCaps"].as_bool() == Some(true) {
                text.to_uppercase()
            } else {
                text.to_owned()
            };
            if !text.trim().is_empty() && visible(primitive["baselineY"].as_f64().unwrap_or(0.0)) {
                chars.push(
                    json!({"t": text, "x": pt(&primitive["x"]), "y": pt(&primitive["baselineY"]),
                                  "w": pt(&primitive["width"]), "s": size}),
                );
            }
        }
        Some("glyphRun") => {
            let text: Vec<char> = primitive["text"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .collect();
            let size = primitive["size"].as_f64().unwrap_or(0.0) * PT_PER_PX;
            let glyphs = primitive["glyphs"].as_array().cloned().unwrap_or_default();
            let mut seen = std::collections::HashSet::new();
            for glyph in glyphs {
                let cluster = glyph["cluster"].as_u64().unwrap_or(0) as usize;
                if !seen.insert(cluster) {
                    continue;
                }
                // clusters index UTF-16 code units; BMP text maps one to one
                let Some(ch) = text.get(cluster) else {
                    continue;
                };
                if ch.is_whitespace() || !visible(glyph["y"].as_f64().unwrap_or(0.0)) {
                    continue;
                }
                chars.push(json!({"t": ch.to_string(), "x": pt(&glyph["x"]), "y": pt(&glyph["y"]), "s": size}));
            }
        }
        _ => {
            for key in ["primitives", "children", "content"] {
                for child in primitive[key].as_array().into_iter().flatten() {
                    collect(child, chars);
                }
            }
        }
    }
}

fn css_size_px(font: &str) -> f64 {
    font.split_whitespace()
        .find_map(|part| part.strip_suffix("px").and_then(|n| n.parse::<f64>().ok()))
        .unwrap_or(16.0)
}

#[test]
fn embedded_faces_decode_obfuscated_styles_and_skip_broken_fonts() {
    let font = include_bytes!("../../../packages/fonts/assets/Carlito-Bold.ttf");
    let mut masked = font.to_vec();
    for (i, byte) in masked[..32].iter_mut().enumerate() {
        *byte ^= 15 - (i % 16) as u8;
    }
    let parts = [
        ("word/fontTable.xml".into(), br#"<w:fonts><w:font w:name="Example"><w:embedBold r:id="bold" w:fontKey="{00010203-0405-0607-0809-0A0B0C0D0E0F}"/><w:embedRegular r:id="bad"/></w:font></w:fonts>"#.to_vec()),
        ("word/_rels/fontTable.xml.rels".into(), br#"<Relationships><Relationship Id="bold" Target="fonts/bold.odttf"/><Relationship Id="bad" Target="fonts/bad.ttf"/></Relationships>"#.to_vec()),
        ("word/fonts/bold.odttf".into(), masked),
        ("word/fonts/bad.ttf".into(), vec![0, 1, 0, 0]),
    ];
    let faces = embedded_faces(&parts);
    assert_eq!(faces.len(), 1);
    assert!(faces.contains_key("example|1|0"));
}
