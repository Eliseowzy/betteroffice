use serde_json::{Value, json};

fn paragraph(id: &str, height: u32) -> Value {
    json!({
        "block":{"kind":"paragraph","id":id,"runs":[{"kind":"text","text":id}]},
        "measure":{"kind":"paragraph","totalHeight":height,"lines":[{
            "headRun":0,"headChar":0,"tailRun":0,"tailChar":id.len(),
            "width":20,"ascent":8,"descent":2,"lineHeight":height
        }]}
    })
}

fn table(width: u32, offset: i32) -> Value {
    let mut rows = Vec::new();
    let mut measured = Vec::new();
    for index in 0..3 {
        let content = paragraph(&format!("row-{index}"), 20);
        rows.push(json!({"id":index,"cantSplit":true,"cells":[{
            "id":index,"blocks":[content["block"]]
        }]}));
        measured.push(json!({"height":20,"cells":[{
            "width":width,"height":20,"blocks":[content["measure"]]
        }]}));
    }
    json!({
        "block":{"kind":"table","id":"floating","rows":rows,"columnWidths":[width],
            "floating":{"horzAnchor":"margin","vertAnchor":"text","tblpX":3,
                "tblpY":offset,"leftFromText":10,"rightFromText":10,"bottomFromText":5}},
        "measure":{"kind":"table","rows":measured,"columnWidths":[width],
            "totalWidth":width,"totalHeight":60}
    })
}

fn layout(prefix: u32, table: Value) -> Value {
    let input = json!({
        "measured":[paragraph("before",prefix),table,paragraph("after",10)],
        "options":{"pageSize":{"w":200,"h":120},
            "margins":{"top":10,"right":10,"bottom":10,"left":10}}
    });
    serde_json::from_str(&docx_layout::layout_to_canonical_json(&input.to_string()).unwrap())
        .unwrap()
}

#[test]
fn full_width_text_floats_fragment_at_remaining_page_capacity() {
    for offset in [0, 10] {
        let output = layout(50, table(180, offset));
        assert_eq!(output["pages"].as_array().unwrap().len(), 2);
        let first = &output["pages"][0]["fragments"][1];
        let next = &output["pages"][1]["fragments"][0];
        assert_eq!(first["rowStart"], 0);
        assert_eq!(first["rowEnd"], 2);
        assert_eq!(first["y"], 60 + offset);
        assert_eq!(first["height"], 40);
        assert_eq!(first["carriedToNext"], true);
        assert_eq!(next["rowStart"], 2);
        assert_eq!(next["rowEnd"], 3);
        assert_eq!(next["y"], 10);
        assert_eq!(next["height"], 20);
        assert_eq!(next["carriedFromPrev"], true);
        assert_eq!(first["x"], 13);
        assert_eq!(next["x"], 13);
        assert_eq!(first["isFloating"], true);
        assert_eq!(next["isFloating"], true);
        assert_eq!(output["pages"][1]["fragments"][1]["y"], 35);
    }
}

#[test]
fn fitting_full_width_floats_retain_their_anchor() {
    let output = layout(10, table(180, 10));
    assert_eq!(output["pages"].as_array().unwrap().len(), 1);
    let fragment = &output["pages"][0]["fragments"][1];
    assert_eq!(fragment["y"], 30);
    assert_eq!(fragment["x"], 13);
    assert_eq!(fragment["rowEnd"], 3);
    assert!(fragment["carriedToNext"].is_null());
    assert_eq!(output["pages"][0]["fragments"][2]["y"], 95);
}

/// Word paginates a side-wrapping text-relative table that crosses the body
/// bottom like any table, and the text after it starts beside its last
/// fragment.
#[test]
fn overflowing_narrow_floats_split_and_page_relative_floats_keep_their_placement() {
    let narrow = layout(50, table(60, 10));
    assert_eq!(narrow["pages"].as_array().unwrap().len(), 2);
    assert_eq!(narrow["pages"][0]["fragments"].as_array().unwrap().len(), 2);
    let first = &narrow["pages"][0]["fragments"][1];
    let next = &narrow["pages"][1]["fragments"][0];
    assert_eq!(first["rowStart"], 0);
    assert_eq!(first["rowEnd"], 2);
    assert_eq!(first["y"], 70);
    assert_eq!(first["height"], 40);
    assert_eq!(first["carriedToNext"], true);
    assert_eq!(next["rowStart"], 2);
    assert_eq!(next["rowEnd"], 3);
    assert_eq!(next["y"], 10);
    assert_eq!(next["height"], 20);
    assert_eq!(next["carriedFromPrev"], true);
    assert_eq!(first["x"], 13);
    assert_eq!(next["x"], 13);
    assert_eq!(next["isFloating"], true);
    assert_eq!(narrow["pages"][1]["fragments"][1]["blockId"], "after");
    assert_eq!(narrow["pages"][1]["fragments"][1]["y"], 10);
    let mut table = table(180, 10);
    table["block"]["floating"]["vertAnchor"] = json!("page");
    let page_relative = layout(50, table);
    assert_eq!(page_relative["pages"][0]["fragments"][1]["y"], 10);
    assert_eq!(page_relative["pages"][0]["fragments"][1]["rowEnd"], 3);
}

/// When not even its first row fits below its position, the table moves whole
/// and its anchor paragraph starts the next page beside it.
#[test]
fn a_narrow_float_whose_first_row_does_not_fit_moves_with_its_anchor() {
    let output = layout(85, table(60, 10));
    assert_eq!(output["pages"].as_array().unwrap().len(), 2);
    assert_eq!(output["pages"][0]["fragments"].as_array().unwrap().len(), 1);
    let moved = &output["pages"][1]["fragments"][0];
    assert_eq!(moved["kind"], "table");
    assert_eq!(moved["rowStart"], 0);
    assert_eq!(moved["rowEnd"], 3);
    assert_eq!(moved["y"], 10);
    assert_eq!(moved["x"], 13);
    assert_eq!(output["pages"][1]["fragments"][1]["blockId"], "after");
    assert_eq!(output["pages"][1]["fragments"][1]["y"], 10);
}

#[test]
fn a_split_narrow_float_wraps_its_measured_anchor_beside_the_last_fragment() {
    use docx_layout::measure_blocks::{MeasurementConfig, measure_blocks_with_floats};
    use docx_layout::types::{BlockExtent, Fragment, Input, LayoutBlock, MeasuredBlock};

    let mut blocks: Vec<LayoutBlock> = serde_json::from_value(json!([
        {"kind":"table","id":"floating","columnWidths":[60],"layoutMode":"fixed",
            "rows":[
                {"id":0,"height":20,"heightRule":"exact","cells":[]},
                {"id":1,"height":20,"heightRule":"exact","cells":[]}
            ],
            "floating":{"horzAnchor":"text","vertAnchor":"text","tblpXSpec":"right",
                "tblpY":5,"leftFromText":10,"rightFromText":10}},
        {"kind":"paragraph","id":"anchor",
            "attrs":{"spacing":{"line":10,"lineRule":"exact"}},
            "runs":[{"kind":"text",
                "text":"alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu"}]}
    ]))
    .unwrap();
    let font = docx_layout::register_measure_font(include_bytes!(
        "../../ooxml-text/tests/fonts/LiberationSans-Regular.ttf"
    ))
    .unwrap();
    let config = MeasurementConfig {
        font_chains: std::collections::BTreeMap::from([(
            "liberation sans|0|0".to_owned(),
            vec![font],
        )]),
        defaults: json!({"fontFamily":"Liberation Sans","fontSize":12}),
        ..MeasurementConfig::default()
    };
    let extents = measure_blocks_with_floats(&mut blocks, &[180.0; 2], &config, None).unwrap();
    let BlockExtent::Paragraph(anchor_measure) = &extents[1] else {
        panic!("anchor paragraph expected");
    };
    assert!(anchor_measure.lines.len() > 1);
    assert_eq!(anchor_measure.lines[0].right_offset, Some(70.0));
    assert!(anchor_measure.lines[0].width <= 110.0);
    let mut input: Input = serde_json::from_value(json!({
        "measured":[paragraph("filler-1",35),paragraph("filler-2",35)],
        "options":{"pageSize":{"w":200,"h":120},
            "margins":{"top":10,"right":10,"bottom":10,"left":10}}
    }))
    .unwrap();
    input.measured.extend(
        blocks
            .into_iter()
            .zip(extents)
            .map(|(block, measure)| MeasuredBlock { block, measure }),
    );
    let output = docx_layout::compute_layout_input(&mut input).unwrap();
    assert_eq!(output.pages.len(), 2);
    let Some(Fragment::Table(first)) = output.pages[0].fragments.last() else {
        panic!("first table fragment expected on page 1");
    };
    assert_eq!(
        (first.x, first.y, first.row_start, first.row_end),
        (130.0, 85.0, 0, 1)
    );
    assert_eq!(first.carried_to_next, Some(true));
    let [Fragment::Table(last), Fragment::Paragraph(anchor)] = output.pages[1].fragments.as_slice()
    else {
        panic!("table and anchor expected on page 2");
    };
    assert_eq!(
        (last.x, last.y, last.row_start, last.row_end),
        (130.0, 10.0, 1, 2)
    );
    assert_eq!((anchor.y, anchor.from_line), (10.0, 0));
    for page in &output.pages {
        for fragment in &page.fragments {
            if let Fragment::Table(table) = fragment {
                assert!(table.y + table.height <= page.size.h - page.margins.bottom);
            }
        }
    }
}

#[test]
fn parity_aligned_floats_split_and_keep_the_first_page_side() {
    for (alignment, x) in [("inside", 10), ("outside", 30)] {
        let mut table = table(160, 10);
        table["block"]["floating"]
            .as_object_mut()
            .unwrap()
            .remove("tblpX");
        table["block"]["floating"]["tblpXSpec"] = json!(alignment);
        let output = layout(50, table);
        let fragments: Vec<_> = output["pages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|page| page["fragments"].as_array().unwrap())
            .filter(|fragment| fragment["kind"] == "table")
            .collect();
        assert_eq!(fragments.len(), 2);
        assert_eq!(fragments[0]["x"], x);
        assert_eq!(fragments[0]["y"], 70);
        assert_eq!(fragments[0]["rowStart"], 0);
        assert_eq!(fragments[0]["rowEnd"], 2);
        assert_eq!(fragments[0]["carriedToNext"], true);
        assert_eq!(fragments[1]["x"], x);
        assert_eq!(fragments[1]["y"], 10);
        assert_eq!(fragments[1]["rowStart"], 2);
        assert_eq!(fragments[1]["rowEnd"], 3);
        assert_eq!(fragments[1]["carriedFromPrev"], true);
    }
}

/// A band opening above the pen still costs the page its height, and the flow
/// already emitted into it stays put — Word instead moves that flow below the
/// band, which a single forward pass cannot do.
#[test]
fn a_page_anchored_band_above_the_pen_costs_the_page_its_height() {
    let mut table = table(180, 10);
    table["block"]["floating"]["vertAnchor"] = json!("page");
    let output = layout(50, table);
    let placed = |id: &str| {
        output["pages"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .flat_map(|(index, page)| {
                page["fragments"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(move |fragment| (index, fragment))
            })
            .find(|(_, fragment)| fragment["blockId"] == id)
            .map(|(index, fragment)| (index, fragment["y"].as_f64().unwrap()))
            .unwrap()
    };
    let band = &output["pages"][0]["fragments"][1];
    assert_eq!(band["y"], 10);
    assert_eq!(band["height"], 60);
    assert_eq!(placed("after"), (1, 10.0));
    // Residue: `before` occupies 10..60, inside the 10..70 band.
    assert_eq!(placed("before"), (0, 10.0));
}

#[test]
fn a_floating_rows_minimum_has_to_fit_before_a_partial_first_slice() {
    // After the first row there is room for two 16 px lines, but the
    // second row may require more space for its first fragment.
    for (minimum, whole) in [(40, true), (32, false)] {
        let mut source = table(180, 0);
        let rows = source["block"]["rows"].as_array_mut().unwrap();
        rows.truncate(2);
        rows[1]["cantSplit"] = json!(false);
        rows[1]["height"] = json!(minimum);
        rows[1]["heightRule"] = json!("atLeast");
        let sizes = source["measure"]["rows"].as_array_mut().unwrap();
        sizes.truncate(2);
        sizes[0]["height"] = json!(65);
        sizes[1]["height"] = json!(64);
        sizes[1]["cells"][0]["height"] = json!(64);
        let cell = &mut sizes[1]["cells"][0]["blocks"][0];
        let mut line = cell["lines"][0].clone();
        line["lineHeight"] = json!(16);
        cell["totalHeight"] = json!(64);
        cell["lines"] = json!(vec![line; 4]);
        source["measure"]["totalHeight"] = json!(129);
        let output = layout(1, source);
        let first = &output["pages"][0]["fragments"];
        assert_eq!(first.as_array().unwrap().len(), 2);
        assert_eq!(first[1]["rowEnd"], if whole { 1 } else { 2 });
        let next = &output["pages"][1]["fragments"][0];
        assert_eq!(next["rowStart"], 1);
        assert_eq!(next["clipTop"].is_null(), whole);
        if !whole {
            assert_eq!(first[1]["clipBottom"], 32);
            assert_eq!(next["clipTop"], 32);
        }
    }
}

#[test]
fn tall_text_float_uses_an_on_sheet_negative_offset_only_at_its_first_fresh_start() {
    for (prefix, offset, first_y) in [(70, -8, 2), (70, -20, 10), (5, -8, 15)] {
        let mut source = table(180, offset);
        for (row, height) in source["measure"]["rows"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .zip([55, 50, 25])
        {
            row["height"] = json!(height);
        }
        source["measure"]["totalHeight"] = json!(130);
        let output = layout(prefix, source);
        let fragments: Vec<_> = output["pages"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|page| page["fragments"].as_array().unwrap())
            .filter(|f| f["kind"] == "table")
            .collect();
        assert_eq!(fragments[0]["y"], first_y);
        assert_eq!(fragments[0]["rowEnd"], if first_y == 2 { 2 } else { 1 });
        assert_eq!(fragments[1]["y"], 10);
    }
}

fn blank_mark(id: &str, rule: &str) -> Value {
    let mut p = paragraph(id, 12);
    p["block"]["runs"] = json!([]);
    p["block"]["attrs"] =
        json!({"spacing":{"after":6, "line":1.2,"lineUnit":"multiplier","lineRule":rule}});
    p["measure"]["lines"][0]["tailChar"] = json!(0);
    p["measure"]["lines"][0]["width"] = json!(0);
    p["measure"]["totalHeight"] = json!(18);
    p
}

fn empty_wrap_doc(mode: u32, offset: i32, anchor: Value, second: Value, wrap: i32) -> Value {
    let mut a = table(180, offset);
    a["block"]["compatibilityMode"] = json!(mode);
    a["block"]["floating"]["topFromText"] = json!(wrap);
    let mut b = a.clone();
    b["block"]["id"] = json!("next-float");
    let input = json!({
        "measured":[a,anchor,second,b,blank_mark("last","auto")],
        "options":{"pageSize":{"w":200,"h":110},"margins":{"top":10,"right":10,"bottom":10,"left":10}}
    });
    serde_json::from_str(&docx_layout::layout_to_canonical_json(&input.to_string()).unwrap())
        .unwrap()
}

#[test]
fn a_modern_text_float_with_clearance_keeps_its_editable_anchor_above_the_table() {
    // Body 10..100. The first blank fits at 10..22 above the float.
    // Below it 10 units remain for the font box but not all auto leading.
    let output = empty_wrap_doc(
        15,
        15,
        blank_mark("first", "auto"),
        blank_mark("second", "auto"),
        0,
    );
    let pages = output["pages"].as_array().unwrap();
    assert_eq!(pages.len(), 2);
    for (index, page) in pages.iter().enumerate() {
        let f = page["fragments"].as_array().unwrap();
        assert_eq!(f.len(), if index == 0 { 3 } else { 2 });
        assert_eq!(f[0]["y"], 25);
        assert_eq!(f[1]["blockId"], if index == 0 { "first" } else { "last" });
        assert_eq!(f[1]["y"], 10);
        assert_eq!(f[1]["toLine"], 1);
    }
    let below = &pages[0]["fragments"][2];
    assert_eq!(below["blockId"], "second");
    assert_eq!(below["y"], 90);
    assert_eq!(below["height"], 12);
}

#[test]
fn a_visible_or_fixed_mark_and_a_gap_too_short_never_use_the_modern_blank_fit() {
    for (mode, offset, anchor, wrap) in [
        (14, 15, blank_mark("first", "auto"), 0),
        (15, 11, blank_mark("first", "auto"), 0),
        (15, 15, paragraph("visible", 12), 0),
        (15, 15, blank_mark("first", "auto"), 4),
    ] {
        let out = empty_wrap_doc(mode, offset, anchor, blank_mark("second", "auto"), wrap);
        let a = &out["pages"][0]["fragments"][1];
        assert!(a.is_null() || a["y"].as_f64().unwrap() >= 75.0 + f64::from(offset));
    }
    let out = empty_wrap_doc(
        15,
        15,
        blank_mark("first", "auto"),
        blank_mark("second", "exact"),
        0,
    );
    assert_eq!(out["pages"][0]["fragments"].as_array().unwrap().len(), 2);
    assert_eq!(out["pages"][1]["fragments"][0]["blockId"], "second");
}

#[test]
fn a_floating_cell_charges_space_after_to_the_paragraph_before_its_page_break() {
    let mut one = paragraph("one", 16);
    let two = paragraph("two", 16);
    one["block"]["attrs"] = json!({"spacing":{"after":8}});
    one["measure"]["totalHeight"] = json!(24);
    let floating = json!({
        "block":{"kind":"table","compatibilityMode":15,"id":"floating","columnWidths":[180],
            "floating":{"vertAnchor":"text","tblpY":0},
            "rows":[{"id":0,"cells":[{"id":0,"blocks":[one["block"],two["block"]]}]}]},
        "measure":{"kind":"table","totalWidth":180,"totalHeight":40,"columnWidths":[180],
            "rows":[{"height":40,"cells":[{"width":180,"height":40,
                "blocks":[one["measure"],two["measure"]]}]}]}
    });
    // A 24px first slice fits exactly, then the second page starts with
    // only the remaining 16px. A 23px budget moves the cell instead.
    let exact = layout(76, floating.clone());
    let left = &exact["pages"][0]["fragments"][1];
    let right = &exact["pages"][1]["fragments"][0];
    assert_eq!(left["clipBottom"], 24);
    assert_eq!(right["clipTop"], 24);
    assert_eq!(right["height"], 16);
    let small = layout(77, floating);
    assert_eq!(small["pages"][0]["fragments"].as_array().unwrap().len(), 1);
    assert_eq!(small["pages"][1]["fragments"][0]["height"], 40);
}

#[test]
fn nested_text_float_offsets_default_to_the_cell_origin_before_the_first_auto_spaced_line() {
    use docx_layout::cell_layout::layout_cell_content;
    use docx_layout::measure_blocks::{MeasurementConfig, measure_block};
    use docx_layout::types::{BlockExtent, LayoutBlock};
    let font = docx_layout::register_measure_font(include_bytes!(
        "../../ooxml-text/tests/fonts/LiberationSans-Regular.ttf"
    ))
    .unwrap();
    let config = MeasurementConfig {
        font_chains: std::collections::BTreeMap::from([(
            "liberation sans|0|0".to_owned(),
            vec![font],
        )]),
        defaults: json!({"fontFamily":"Liberation Sans","fontSize":12}),
        ..Default::default()
    };
    let padding = json!({"top":0,"bottom":0,"left":0,"right":0});
    for (auto, start) in [(true, 0.0), (false, 8.0)] {
        let mut block:LayoutBlock=serde_json::from_value(json!({
            "kind":"table","id":"outer","columnWidths":[220],
            "rows":[{"id":"row","cells":[{"id":"cell","padding":padding,"blocks":[
                {"kind":"table","id":"inner","columnWidths":[80],"cellMarginLeft":7,
                 "floating":{"vertAnchor":"text","horzAnchor":"text","leftFromText":4,"rightFromText":4},
                 "rows":[{"id":"r","height":40,"heightRule":"exact",
                    "cells":[{"id":"c","padding":padding,"blocks":[]}]}]},
                {"kind":"paragraph","id":"side",
                    "attrs":{"spacing":{"before":8,"beforeAuto":auto,"line":16,"lineRule":"exact"}},
                    "runs":[{"kind":"text","text":"side"}]}
            ]}]}]
        })).unwrap();
        let measured = measure_block(&mut block, 220.0, &config).unwrap();
        let (LayoutBlock::Table(table), BlockExtent::Table(m)) = (&block, &measured) else {
            panic!()
        };
        let cell = &table.rows[0].cells[0];
        let size = &m.rows[0].cells[0];
        let positions = layout_cell_content(Some(&cell.blocks), Some(&size.blocks), 0.0);
        assert_eq!(positions.line_tops[1], vec![start]);
        assert_eq!(positions.content_height, 40.0);
        let BlockExtent::Paragraph(p) = &size.blocks[1] else {
            panic!()
        };
        assert_eq!(p.lines[0].left_offset, Some(84.0));
    }
}
