use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use docx_parse::block::BlockContent;
use docx_parse::borders::Borders;
use docx_parse::formatting::{
    CellMargins, FloatingTableProperties, TableCellFormatting, TableFormatting, TableLook,
    TableMeasurement, TableRowFormatting,
};
use docx_parse::paragraph::{RawAttribute, TrackedChangeInfo};
use docx_parse::scalars::{ColorValue, ShadingProperties};
use docx_parse::table::{
    Table, TableCell, TableCellPropertyChange, TablePropertyChange, TableRow,
    TableRowPropertyChange, TableStructuralChangeInfo,
};
use serde_json::Value;
use yrs::Any;

use super::{
    Attrs, Lowered, LoweringInput, ProjectionContext, ProjectionError, ProjectionFamily,
    ProjectionHooks, StoryPosition, StoryProjection, StoryState, json_value, markers_dispatch,
};

fn any_to_json(value: &Any) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

const MAX_TABLE_COLUMNS: usize = 16_384;

pub(super) struct Hooks;
pub(super) type StoryData = ();

impl ProjectionHooks for Hooks {
    fn family(&self) -> ProjectionFamily {
        ProjectionFamily::Tables
    }

    fn lower(
        &self,
        context: &mut ProjectionContext<'_, '_>,
        story: &mut StoryPosition<'_>,
        input: LoweringInput<'_>,
    ) -> Result<Lowered, ProjectionError> {
        if input.kind != "table" {
            return Ok(Lowered::Deferred);
        }
        let projected = table_from_payload(context, story, input.payload)?;
        Ok(Lowered::Blocks(projected))
    }
}

struct CellBaseline {
    attributes: Value,
    paragraph_formatting: Option<Value>,
    run_formatting: Option<Value>,
}

struct Anchor {
    row: usize,
    col: usize,
    rowspan: usize,
    colspan: usize,
    cell: TableCell,
}

fn table_from_payload(
    context: &mut ProjectionContext<'_, '_>,
    _story: &mut StoryPosition<'_>,
    payload: &Attrs,
) -> Result<StoryProjection, ProjectionError> {
    let row_payloads = match payload.get("rows") {
        Some(Any::Array(rows)) => rows.as_ref(),
        _ => &[],
    };

    let mut source_prefix: Option<String> = None;
    let mut source_table: Option<Arc<Table>> = None;
    'find_source: for row in row_payloads {
        let Any::Map(row) = row else { continue };
        let Some(Any::Array(cells)) = row.get("cells") else {
            continue;
        };
        for cell in cells.iter() {
            let Any::Map(cell) = cell else { continue };
            let tc_pr = map_field(cell, "tcPr");
            let origin = tc_pr
                .and_then(|m| str_field(m, "_sourceCellStory"))
                .or_else(|| str_field(cell, "story"));
            let Some(prefix) = origin.and_then(cell_table_prefix) else {
                continue;
            };
            if let Some(BlockContent::Table(table)) = context.source.containers.get(prefix) {
                source_prefix = Some(prefix.to_owned());
                source_table = Some(Arc::clone(table));
                break 'find_source;
            }
        }
    }

    let mut table_resolved_margins: Option<Value> = None;
    let mut source_cells: HashMap<String, CellBaseline> = HashMap::new();
    if let (Some(prefix), Some(table)) = (&source_prefix, &source_table) {
        let baseline = context.inheritance.table_attrs(&json_value(table)?);
        if let Some(margins) = baseline
            .get("attributes")
            .and_then(|a| a.get("cellMargins"))
            .filter(|v| !v.is_null())
        {
            table_resolved_margins = Some(margins.clone());
        }
        if let Some(rows) = baseline.get("rows").and_then(Value::as_array) {
            for (row_idx, row) in rows.iter().enumerate() {
                let Some(cells) = row.as_array() else {
                    continue;
                };
                for (cell_idx, cell) in cells.iter().enumerate() {
                    let attributes = cell.get("attributes").cloned().unwrap_or(Value::Null);
                    let paragraph_formatting = cell
                        .get("paragraphFormatting")
                        .filter(|v| !v.is_null())
                        .cloned();
                    let run_formatting =
                        cell.get("runFormatting").filter(|v| !v.is_null()).cloned();
                    source_cells.insert(
                        format!("{prefix}:r{row_idx}c{cell_idx}"),
                        CellBaseline {
                            attributes,
                            paragraph_formatting,
                            run_formatting,
                        },
                    );
                }
            }
        }
    }

    let mut result = StoryProjection::default();
    let mut occupied: Vec<Vec<bool>> = Vec::new();
    let mut anchors: Vec<Anchor> = Vec::new();
    let mut total_columns: usize = 0;

    for (row_index, row_any) in row_payloads.iter().enumerate() {
        let Any::Map(row_map) = row_any else {
            continue;
        };
        let mut column = table_row_grid_before(map_field(row_map, "trPr"));
        let Some(Any::Array(cells)) = row_map.get("cells") else {
            continue;
        };
        for cell_any in cells.iter() {
            let Any::Map(cell_map) = cell_any else {
                continue;
            };
            while occupied
                .get(row_index)
                .and_then(|r| r.get(column))
                .copied()
                .unwrap_or(false)
            {
                column += 1;
            }
            let tc_pr = map_field(cell_map, "tcPr");
            let rowspan = tc_pr
                .and_then(|m| num_field(m, "rowspan"))
                .map(|n| n as usize)
                .filter(|&n| n > 0)
                .unwrap_or(1);
            let colspan = tc_pr
                .and_then(|m| num_field(m, "colspan"))
                .map(|n| n as usize)
                .filter(|&n| n > 0)
                .unwrap_or(1);
            let cell = table_cell_from_payload(context, cell_map, &source_cells, &mut result)?;
            anchors.push(Anchor {
                row: row_index,
                col: column,
                rowspan,
                colspan,
                cell,
            });
            for r in row_index..row_index + rowspan {
                if occupied.len() <= r {
                    occupied.resize_with(r + 1, Vec::new);
                }
                if occupied[r].len() < column + colspan {
                    occupied[r].resize(column + colspan, false);
                }
                occupied[r][column..column + colspan].fill(true);
            }
            column += colspan;
            total_columns = total_columns.max(column);
        }
    }

    let mut by_start: HashMap<(usize, usize), usize> = HashMap::new();
    let mut by_covered: HashMap<(usize, usize), usize> = HashMap::new();
    for (idx, anchor) in anchors.iter().enumerate() {
        by_start.insert((anchor.row, anchor.col), idx);
        for r in anchor.row..anchor.row + anchor.rowspan {
            for c in anchor.col..anchor.col + anchor.colspan {
                by_covered.insert((r, c), idx);
            }
        }
    }

    let mut rows = Vec::with_capacity(row_payloads.len());
    for (row_index, row_any) in row_payloads.iter().enumerate() {
        let row_map = match row_any {
            Any::Map(m) => Some(m.as_ref()),
            _ => None,
        };
        let tr_pr = row_map.and_then(|m| map_field(m, "trPr"));
        let mut cells = Vec::new();
        let mut col = table_row_grid_before(tr_pr);
        while col < total_columns {
            if let Some(&idx) = by_start.get(&(row_index, col)) {
                let anchor = &anchors[idx];
                let mut formatting = anchor.cell.formatting.clone().unwrap_or_default();
                if anchor.colspan > 1 {
                    formatting.grid_span = Some(anchor.colspan as f64);
                } else {
                    formatting.grid_span = None;
                }
                if anchor.rowspan > 1 {
                    formatting.v_merge = Some("restart".to_owned());
                } else if !matches!(formatting.v_merge.as_deref(), Some("restart" | "continue")) {
                    formatting.v_merge = None;
                }
                let mut cell = anchor.cell.clone();
                cell.formatting =
                    (formatting != TableCellFormatting::default()).then_some(formatting);
                cells.push(cell);
                col += anchor.colspan;
                continue;
            }
            if let Some(&idx) = by_covered.get(&(row_index, col)) {
                let covering = &anchors[idx];
                let mut formatting = covering.cell.formatting.clone().unwrap_or_default();
                if covering.colspan > 1 {
                    formatting.grid_span = Some(covering.colspan as f64);
                } else {
                    formatting.grid_span = None;
                }
                formatting.v_merge = Some("continue".to_owned());
                let mut cell = covering.cell.clone();
                cell.content = Vec::new();
                cell.formatting = Some(formatting);
                cells.push(cell);
                col += covering.colspan;
                continue;
            }
            col += 1;
        }

        let extra_attributes = tr_pr
            .and_then(|m| m.get("_extraAttributes"))
            .and_then(|v| serde_json::from_value::<Vec<RawAttribute>>(any_to_json(v)).ok());
        let formatting = table_row_attrs_to_formatting(tr_pr);
        let ins = tr_pr.and_then(|m| tracked_info(m.get("trIns")));
        let del = tr_pr.and_then(|m| tracked_info(m.get("trDel")));
        let structural_change = if let Some(info) = ins {
            Some(TableStructuralChangeInfo {
                node_type: "tableRowInsertion".to_owned(),
                info,
                v_merge: None,
                v_merge_orig: None,
            })
        } else {
            del.map(|info| TableStructuralChangeInfo {
                node_type: "tableRowDeletion".to_owned(),
                info,
                v_merge: None,
                v_merge_orig: None,
            })
        };
        let property_changes = tr_pr
            .and_then(|m| m.get("trPrChange"))
            .and_then(|v| {
                serde_json::from_value::<Vec<TableRowPropertyChange>>(any_to_json(v)).ok()
            })
            .filter(|v| !v.is_empty());

        rows.push(TableRow {
            node_type: "tableRow".to_owned(),
            extra_attributes,
            formatting,
            property_changes,
            structural_change,
            structural_deletion: None,
            cells,
            leading_bookmarks: None,
            trailing_bookmarks: None,
        });
    }

    normalize_vmerge_runs(&mut rows);

    let grid: Vec<f64> = match payload.get("grid") {
        Some(Any::Array(items)) => items.iter().filter_map(any_num).collect(),
        _ => Vec::new(),
    };
    let column_widths = (!grid.is_empty()).then_some(grid);
    let tbl_pr = match payload.get("tblPr") {
        Some(Any::Map(m)) => Some(m.as_ref()),
        _ => None,
    };
    let mut formatting = table_attrs_to_formatting(tbl_pr, table_resolved_margins.as_ref());
    let has_original_formatting = tbl_pr
        .and_then(|m| m.get("_originalFormatting"))
        .is_some_and(|v| !matches!(v, Any::Null | Any::Undefined));
    if formatting
        .as_ref()
        .and_then(|f| f.borders.as_ref())
        .is_none()
        && !has_original_formatting
    {
        if let Some(borders) = infer_table_borders(&rows) {
            let mut next = formatting.unwrap_or_default();
            next.borders = Some(borders);
            formatting = Some(next);
        }
    }
    let property_changes = tbl_pr
        .and_then(|m| m.get("tblPrChange"))
        .and_then(|v| serde_json::from_value::<Vec<TablePropertyChange>>(any_to_json(v)).ok())
        .filter(|v| !v.is_empty());

    let mut table = Table {
        node_type: "table".to_owned(),
        formatting,
        property_changes,
        column_widths,
        rows,
        trailing_bookmarks: None,
    };

    if let Some(source) = &source_table {
        preserve_untouched_table_bookmarks(&mut table, source);
    }

    result.blocks.push(BlockContent::Table(Arc::new(table)));
    Ok(result)
}

fn preserve_untouched_table_bookmarks(table: &mut Table, source: &Table) {
    if source.trailing_bookmarks.is_some() {
        table.trailing_bookmarks = source.trailing_bookmarks.clone();
    }
    if table.rows.len() == source.rows.len() {
        for (row, src_row) in table.rows.iter_mut().zip(&source.rows) {
            row.leading_bookmarks = src_row.leading_bookmarks.clone();
            row.trailing_bookmarks = src_row.trailing_bookmarks.clone();
            if row.cells.len() == src_row.cells.len() {
                for (cell, src_cell) in row.cells.iter_mut().zip(&src_row.cells) {
                    cell.leading_bookmarks = src_cell.leading_bookmarks.clone();
                }
            }
        }
    }
}

fn table_cell_from_payload(
    context: &mut ProjectionContext<'_, '_>,
    cell_map: &HashMap<String, Any>,
    source_cells: &HashMap<String, CellBaseline>,
    result: &mut StoryProjection,
) -> Result<TableCell, ProjectionError> {
    let tc_pr = map_field(cell_map, "tcPr");
    let origin = tc_pr.and_then(|m| str_field(m, "_sourceCellStory"));
    let story_id = str_field(cell_map, "story");
    let baseline_key = origin.or(story_id);
    let baseline = baseline_key.and_then(|k| source_cells.get(k));

    let content = if let Some(id) = story_id
        && crate::story_ref(context.txn, id).is_ok()
    {
        let state = StoryState {
            table_paragraph_formatting: baseline.and_then(|b| b.paragraph_formatting.clone()),
            table_run_formatting: baseline.and_then(|b| b.run_formatting.clone()),
            in_table_cell: true,
            ..StoryState::default()
        };
        let projected = context.project_content_story(id, state)?;
        result.deferred.extend(projected.deferred.iter().cloned());
        result
            .session_revision_placeholders
            .extend(projected.session_revision_placeholders.iter().cloned());
        result
            .created_list_sites
            .extend(projected.created_list_sites.iter().cloned());
        projected.blocks.clone()
    } else {
        Vec::new()
    };

    let formatting = table_cell_attrs_to_formatting(tc_pr, baseline, origin.is_some());
    let structural_change = tc_pr
        .and_then(|m| map_field(m, "cellMarker"))
        .and_then(|marker| {
            let kind = str_field(marker, "kind")?;
            let info = tracked_info(marker.get("info")).unwrap_or(TrackedChangeInfo {
                id: 0.0,
                author: "Unknown".to_owned(),
                date: None,
            });
            match kind {
                "ins" => Some(TableStructuralChangeInfo {
                    node_type: "tableCellInsertion".to_owned(),
                    info,
                    v_merge: None,
                    v_merge_orig: None,
                }),
                "del" => Some(TableStructuralChangeInfo {
                    node_type: "tableCellDeletion".to_owned(),
                    info,
                    v_merge: None,
                    v_merge_orig: None,
                }),
                _ => Some(TableStructuralChangeInfo {
                    node_type: "tableCellMerge".to_owned(),
                    info,
                    v_merge: str_field(marker, "vMerge").map(str::to_owned),
                    v_merge_orig: str_field(marker, "vMergeOrig").map(str::to_owned),
                }),
            }
        });
    let property_changes = tc_pr
        .and_then(|m| m.get("tcPrChange"))
        .and_then(|v| serde_json::from_value::<Vec<TableCellPropertyChange>>(any_to_json(v)).ok())
        .filter(|v| !v.is_empty());

    Ok(TableCell {
        node_type: "tableCell".to_owned(),
        formatting,
        property_changes,
        structural_change,
        content,
        leading_bookmarks: None,
    })
}

fn table_attrs_to_formatting(
    tbl_pr: Option<&HashMap<String, Any>>,
    resolved_margins: Option<&Value>,
) -> Option<TableFormatting> {
    let orig = tbl_pr
        .and_then(|m| m.get("_originalFormatting"))
        .filter(|v| !matches!(v, Any::Null | Any::Undefined))
        .and_then(|v| serde_json::from_value::<TableFormatting>(any_to_json(v)).ok());

    let cell_margins_json = tbl_pr
        .and_then(|m| m.get("cellMargins"))
        .filter(|v| !matches!(v, Any::Null | Any::Undefined))
        .map(any_to_json);
    let margins_same = same_json_opt(cell_margins_json.as_ref(), resolved_margins);
    let margins = if margins_same {
        orig.as_ref().and_then(|o| o.cell_margins.clone())
    } else {
        cell_margins_json.as_ref().and_then(measurement_margins)
    };

    let style_id = tbl_pr
        .and_then(|m| str_field(m, "styleId"))
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let width = tbl_pr.and_then(|m| num_field(m, "width"));
    let width_type = tbl_pr
        .and_then(|m| str_field(m, "widthType"))
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let justification = tbl_pr
        .and_then(|m| str_field(m, "justification"))
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let layout = tbl_pr
        .and_then(|m| str_field(m, "tableLayout"))
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let floating = tbl_pr
        .and_then(|m| m.get("floating"))
        .filter(|v| !matches!(v, Any::Null | Any::Undefined))
        .and_then(|v| serde_json::from_value::<FloatingTableProperties>(any_to_json(v)).ok());
    let look = tbl_pr
        .and_then(|m| m.get("look"))
        .filter(|v| !matches!(v, Any::Null | Any::Undefined))
        .and_then(|v| serde_json::from_value::<TableLook>(any_to_json(v)).ok());
    let bidi = tbl_pr.and_then(|m| bool_field(m, "bidi")).filter(|&b| b);

    if let Some(orig) = orig {
        let mut result = orig.clone();
        if style_id != orig.style_id {
            result.style_id = style_id;
        }
        if justification != orig.justification {
            result.justification = justification;
        }
        if floating != orig.floating {
            result.floating = floating;
        }
        if layout != orig.layout {
            result.layout = layout;
        }
        if look != orig.look {
            result.look = look;
        }
        if bidi != orig.bidi {
            result.bidi = bidi;
        }
        let orig_w_val = orig.width.as_ref().map(|w| w.value);
        let orig_w_type = orig.width.as_ref().map(|w| w.kind.as_str());
        if width != orig_w_val || width_type.as_deref() != orig_w_type {
            result.width = if width.is_some() || width_type.is_some() {
                Some(TableMeasurement {
                    value: width.unwrap_or(0.0),
                    kind: width_type.unwrap_or_else(|| "dxa".to_owned()),
                })
            } else {
                None
            };
        }
        if !margins_same {
            result.cell_margins = margins;
        }
        return Some(result);
    }

    let has_formatting = style_id.is_some()
        || width.is_some()
        || width_type.is_some()
        || justification.is_some()
        || layout.is_some()
        || floating.is_some()
        || margins.is_some()
        || look.is_some()
        || bidi.is_some();
    if !has_formatting {
        return None;
    }
    Some(TableFormatting {
        style_id,
        width: if width.is_some() || width_type.is_some() {
            Some(TableMeasurement {
                value: width.unwrap_or(0.0),
                kind: width_type.unwrap_or_else(|| "dxa".to_owned()),
            })
        } else {
            None
        },
        justification,
        layout,
        floating,
        cell_margins: margins,
        look,
        bidi,
        ..TableFormatting::default()
    })
}

fn table_row_attrs_to_formatting(
    tr_pr: Option<&HashMap<String, Any>>,
) -> Option<TableRowFormatting> {
    let orig = tr_pr
        .and_then(|m| m.get("_originalFormatting"))
        .filter(|v| !matches!(v, Any::Null | Any::Undefined))
        .and_then(|v| serde_json::from_value::<TableRowFormatting>(any_to_json(v)).ok());

    let height = tr_pr
        .and_then(|m| num_field(m, "height"))
        .filter(|&n| n != 0.0);
    let height_rule = tr_pr
        .and_then(|m| str_field(m, "heightRule"))
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let is_header = tr_pr
        .and_then(|m| bool_field(m, "isHeader"))
        .unwrap_or(false);

    if let Some(orig) = orig {
        let mut result = orig.clone();
        let orig_height = orig.height.as_ref().map(|h| h.value).filter(|&v| v != 0.0);
        if height != orig_height {
            result.height = height.map(|value| TableMeasurement {
                value,
                kind: "dxa".to_owned(),
            });
        }
        if height_rule != orig.height_rule {
            result.height_rule = height_rule;
        }
        if is_header != orig.header.unwrap_or(false) {
            result.header = is_header.then_some(true);
        }
        return Some(result);
    }

    if height.is_none() && !is_header {
        return None;
    }
    Some(TableRowFormatting {
        height: height.map(|value| TableMeasurement {
            value,
            kind: "dxa".to_owned(),
        }),
        height_rule,
        header: is_header.then_some(true),
        ..TableRowFormatting::default()
    })
}

fn table_cell_attrs_to_formatting(
    tc_pr: Option<&HashMap<String, Any>>,
    baseline: Option<&CellBaseline>,
    has_origin: bool,
) -> Option<TableCellFormatting> {
    let mut orig = tc_pr
        .and_then(|m| m.get("_originalFormatting"))
        .filter(|v| !matches!(v, Any::Null | Any::Undefined))
        .and_then(|v| serde_json::from_value::<TableCellFormatting>(any_to_json(v)).ok());

    if has_origin && orig.is_none() {
        if let Some(base_orig) = baseline
            .and_then(|b| b.attributes.get("_originalFormatting"))
            .filter(|v| v.is_object())
            .and_then(|v| serde_json::from_value::<TableCellFormatting>(v.clone()).ok())
        {
            let mut formatting = base_orig;
            formatting.grid_span = None;
            formatting.v_merge = None;
            orig = Some(formatting);
        }
    }

    let resolved_borders = baseline
        .and_then(|b| b.attributes.get("borders"))
        .filter(|v| !v.is_null());
    let resolved_margins = baseline
        .and_then(|b| b.attributes.get("margins"))
        .filter(|v| !v.is_null());

    let borders_json = tc_pr
        .and_then(|m| m.get("borders"))
        .filter(|v| !matches!(v, Any::Null | Any::Undefined))
        .map(any_to_json);
    let borders_same = same_json_opt(borders_json.as_ref(), resolved_borders);
    let borders = if borders_same {
        orig.as_ref().and_then(|o| o.borders.clone())
    } else {
        borders_json
            .as_ref()
            .and_then(|v| serde_json::from_value::<Borders>(v.clone()).ok())
    };

    let margins_json = tc_pr
        .and_then(|m| m.get("margins"))
        .filter(|v| !matches!(v, Any::Null | Any::Undefined))
        .map(any_to_json);
    let margins_same = same_json_opt(margins_json.as_ref(), resolved_margins);
    let margins = if margins_same {
        orig.as_ref().and_then(|o| o.margins.clone())
    } else {
        margins_json.as_ref().and_then(measurement_margins)
    };

    let colspan = tc_pr
        .and_then(|m| num_field(m, "colspan"))
        .map(|n| n as usize)
        .unwrap_or(1);
    let rowspan = tc_pr
        .and_then(|m| num_field(m, "rowspan"))
        .map(|n| n as usize)
        .unwrap_or(1);
    let width = tc_pr.and_then(|m| num_field(m, "width"));
    let width_type = tc_pr
        .and_then(|m| str_field(m, "widthType"))
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let vertical_align = tc_pr
        .and_then(|m| str_field(m, "verticalAlign"))
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let bg = tc_pr
        .and_then(|m| str_field(m, "backgroundColor"))
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let orig_resolved_fill = tc_pr
        .and_then(|m| str_field(m, "_originalResolvedFill"))
        .map(str::to_owned);
    let text_direction = tc_pr
        .and_then(|m| str_field(m, "textDirection"))
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    if let Some(orig) = orig {
        let mut result = orig.clone();
        if colspan > 1 {
            result.grid_span = Some(colspan as f64);
        }
        if let Some(w) = width {
            result.width = Some(TableMeasurement {
                value: w,
                kind: width_type.unwrap_or_else(|| "dxa".to_owned()),
            });
        }
        if vertical_align != orig.vertical_align {
            result.vertical_align = vertical_align;
        }
        if bg != orig_resolved_fill {
            result.shading = bg.map(|rgb| ShadingProperties {
                fill: Some(ColorValue {
                    rgb: Some(rgb),
                    ..ColorValue::default()
                }),
                ..ShadingProperties::default()
            });
        }
        if !borders_same {
            result.borders = borders;
        }
        if !margins_same {
            result.margins = margins;
        }
        if text_direction != orig.text_direction {
            result.text_direction = text_direction;
        }
        return Some(result);
    }

    let fill = if bg != orig_resolved_fill { bg } else { None };
    let has_formatting = colspan > 1
        || rowspan > 1
        || width.is_some()
        || vertical_align.is_some()
        || fill.is_some()
        || borders.is_some()
        || margins.is_some()
        || text_direction.is_some();
    if !has_formatting {
        return None;
    }
    Some(TableCellFormatting {
        grid_span: (colspan > 1).then_some(colspan as f64),
        width: width.map(|value| TableMeasurement {
            value,
            kind: width_type.unwrap_or_else(|| "dxa".to_owned()),
        }),
        vertical_align,
        text_direction,
        shading: fill.map(|rgb| ShadingProperties {
            fill: Some(ColorValue {
                rgb: Some(rgb),
                ..ColorValue::default()
            }),
            ..ShadingProperties::default()
        }),
        borders,
        margins,
        ..TableCellFormatting::default()
    })
}

fn measurement_margins(value: &Value) -> Option<CellMargins> {
    let obj = value.as_object()?;
    let side = |key: &str| {
        obj.get(key)
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite())
            .map(|value| TableMeasurement {
                value,
                kind: "dxa".to_owned(),
            })
    };
    Some(CellMargins {
        top: side("top"),
        bottom: side("bottom"),
        left: side("left"),
        right: side("right"),
        start: None,
        end: None,
    })
}

fn infer_table_borders(rows: &[TableRow]) -> Option<Borders> {
    let first_row = &rows.first()?.cells;
    let last_row = &rows.last()?.cells;
    let corner = first_row.first()?.formatting.as_ref()?.borders.as_ref()?;
    let borders = Borders {
        top: corner.top.clone(),
        left: corner.left.clone(),
        bottom: last_row
            .first()
            .and_then(|c| c.formatting.as_ref())
            .and_then(|f| f.borders.as_ref())
            .and_then(|b| b.bottom.clone()),
        right: first_row
            .last()
            .and_then(|c| c.formatting.as_ref())
            .and_then(|f| f.borders.as_ref())
            .and_then(|b| b.right.clone()),
        inside_h: if rows.len() > 1 {
            corner.bottom.clone()
        } else {
            None
        },
        inside_v: if first_row.len() > 1 {
            corner.right.clone()
        } else {
            None
        },
        ..Borders::default()
    };
    (borders != Borders::default()).then_some(borders)
}

fn normalize_vmerge_runs(rows: &mut [TableRow]) {
    let mut columns: BTreeMap<usize, Vec<(usize, usize)>> = BTreeMap::new();
    for (row_index, row) in rows.iter().enumerate() {
        let mut column = row
            .formatting
            .as_ref()
            .and_then(|f| f.grid_before)
            .map(|n| n as usize)
            .unwrap_or(0);
        for (cell_index, cell) in row.cells.iter().enumerate() {
            let start = column;
            let span = cell
                .formatting
                .as_ref()
                .and_then(|f| f.grid_span)
                .map(|n| n as usize)
                .filter(|&n| n > 0)
                .unwrap_or(1);
            column += span;
            if cell
                .formatting
                .as_ref()
                .and_then(|f| f.v_merge.as_deref())
                .is_some()
            {
                columns
                    .entry(start)
                    .or_default()
                    .push((row_index, cell_index));
            }
        }
    }

    let mut to_clear: Vec<(usize, usize)> = Vec::new();
    for entries in columns.values() {
        let mut start: Option<(usize, usize)> = None;
        let mut length: usize = 0;
        let mut last_row: Option<usize> = None;
        for &(row_index, cell_index) in entries {
            let marker = rows[row_index].cells[cell_index]
                .formatting
                .as_ref()
                .and_then(|f| f.v_merge.as_deref());
            match marker {
                Some("restart") => {
                    if let Some(pos) = start
                        && length < 2
                    {
                        to_clear.push(pos);
                    }
                    start = Some((row_index, cell_index));
                    length = 1;
                    last_row = Some(row_index);
                }
                Some("continue") => {
                    if start.is_some() && last_row.is_some_and(|prev| row_index == prev + 1) {
                        length += 1;
                        last_row = Some(row_index);
                    } else {
                        if let Some(pos) = start
                            && length < 2
                        {
                            to_clear.push(pos);
                        }
                        start = None;
                        length = 0;
                        to_clear.push((row_index, cell_index));
                    }
                }
                _ => {}
            }
        }
        if let Some(pos) = start
            && length < 2
        {
            to_clear.push(pos);
        }
    }

    for (row_index, cell_index) in to_clear {
        let cell = &mut rows[row_index].cells[cell_index];
        if let Some(formatting) = &mut cell.formatting {
            formatting.v_merge = None;
            if *formatting == TableCellFormatting::default() {
                cell.formatting = None;
            }
        }
    }
}

fn table_row_grid_before(tr_pr: Option<&HashMap<String, Any>>) -> usize {
    let original = tr_pr.and_then(|m| map_field(m, "_originalFormatting"));
    let val = tr_pr
        .and_then(|m| m.get("gridBefore"))
        .or_else(|| original.and_then(|o| o.get("gridBefore")));
    val.and_then(any_num)
        .filter(|n| n.fract() == 0.0 && *n >= 0.0)
        .map(|n| (n as usize).min(MAX_TABLE_COLUMNS))
        .unwrap_or(0)
}

fn cell_table_prefix(story: &str) -> Option<&str> {
    let base = story.split('~').next().unwrap_or(story);
    crate::structured::source::cell_table(base)
}

fn tracked_info(value: Option<&Any>) -> Option<TrackedChangeInfo> {
    let Any::Map(map) = value? else {
        return None;
    };
    let id = map
        .get("id")
        .map(markers_dispatch::any_revision_id)
        .unwrap_or(0.0);
    let author = str_field(map, "author").unwrap_or("Unknown").to_owned();
    let date = str_field(map, "date").map(str::to_owned);
    Some(TrackedChangeInfo { id, author, date })
}

fn same_json_opt(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => same_json(x, y),
        _ => false,
    }
}

fn same_json(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => match (x.as_f64(), y.as_f64()) {
            (Some(xf), Some(yf)) => xf == yf,
            _ => x == y,
        },
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same_json(a, b))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|yv| same_json(v, yv)))
        }
        _ => false,
    }
}

fn map_field<'a>(map: &'a HashMap<String, Any>, key: &str) -> Option<&'a HashMap<String, Any>> {
    match map.get(key)? {
        Any::Map(m) => Some(m),
        _ => None,
    }
}

fn str_field<'a>(map: &'a HashMap<String, Any>, key: &str) -> Option<&'a str> {
    match map.get(key)? {
        Any::String(s) => Some(s),
        _ => None,
    }
}

fn bool_field(map: &HashMap<String, Any>, key: &str) -> Option<bool> {
    match map.get(key)? {
        Any::Bool(b) => Some(*b),
        _ => None,
    }
}

fn num_field(map: &HashMap<String, Any>, key: &str) -> Option<f64> {
    any_num(map.get(key)?)
}

fn any_num(value: &Any) -> Option<f64> {
    match value {
        Any::Number(n) if n.is_finite() => Some(*n),
        Any::BigInt(n) => Some(*n as f64),
        _ => None,
    }
}
