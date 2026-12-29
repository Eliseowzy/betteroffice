use std::collections::BTreeSet;

use docx_parse::chart::Chart;
use docx_parse::drawingml::{
    GeometryPathCommand, GradientFill, GradientStop, ShapeFill, ShapeOutline, Transform2D,
};
use docx_parse::formatting::TextFormatting;
use docx_parse::image::{
    Image, ImageCrop, ImagePadding, ImagePosition, ImageSize, ImageWrap, PositionAxis,
};
use docx_parse::inline::{InlineNode, Run, RunContent, RunType};
use docx_parse::paragraph::ParagraphContent;
use docx_parse::scalars::ColorValue;
use docx_parse::shape::Shape;
use docx_parse::vml::HorizontalRule;
use serde::Deserialize;
use serde_json::{Map, Value};
use yrs::Any;

use super::paragraph::same_option;
use super::{
    Attrs, ProjectionContext, ProjectionError, StoryState, attr_string, decode, json_value, runs,
};

fn pixels_to_emu(px: f64) -> f64 {
    ((px / 96.0) * 914_400.0 + 0.5).floor()
}

fn any_num(value: Option<&Any>) -> Option<f64> {
    value.and_then(crate::bridge::any_number)
}

fn any_bool(value: Option<&Any>) -> Option<bool> {
    match value {
        Some(Any::Bool(value)) => Some(*value),
        _ => None,
    }
}

fn any_str(value: Option<&Any>) -> Option<&str> {
    crate::read_types::payload_str(value)
}

fn non_empty_str(value: Option<&Any>) -> Option<String> {
    any_str(value).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn parse_rotate_deg(transform: &str) -> Option<f64> {
    let rest = transform.split("rotate(").nth(1)?;
    let deg = rest.split("deg)").next()?;
    deg.parse::<f64>().ok().filter(|value| value.is_finite())
}

pub(super) fn resolve_media_in_value(
    context: &ProjectionContext<'_, '_>,
    value: &mut Value,
) -> Result<(), ProjectionError> {
    let mut pending = vec![value];
    while let Some(current) = pending.pop() {
        match current {
            Value::Array(items) => pending.extend(items.iter_mut()),
            Value::Object(fields) => {
                for (key, field) in fields {
                    if key == "src"
                        && let Some(src) = field.as_str()
                        && src.starts_with("media:")
                    {
                        *field = Value::String(context.resolve_media_src(src)?);
                    } else {
                        pending.push(field);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn image_from_payload(
    context: &ProjectionContext<'_, '_>,
    payload: &Attrs,
) -> Result<Image, ProjectionError> {
    let wrap_type = non_empty_str(payload.get("wrapType")).unwrap_or_else(|| "inline".to_owned());
    let wrap = ImageWrap {
        wrap_type,
        wrap_text: non_empty_str(payload.get("wrapText")),
        dist_t: any_num(payload.get("distTop")).map(pixels_to_emu),
        dist_b: any_num(payload.get("distBottom")).map(pixels_to_emu),
        dist_l: any_num(payload.get("distLeft")).map(pixels_to_emu),
        dist_r: any_num(payload.get("distRight")).map(pixels_to_emu),
        polygon: None,
    };

    let src = any_str(payload.get("src")).unwrap_or("");
    let relationship = any_str(payload.get("rId")).unwrap_or("");
    let src = if context.native_save && !relationship.is_empty() {
        src.to_owned()
    } else {
        context.resolve_media_src(src)?
    };
    let mut image = Image {
        image_type: "image".to_owned(),
        id: None,
        name: None,
        relationship_id: relationship.to_owned(),
        src: Some(src),
        mime_type: None,
        filename: None,
        alt: non_empty_str(payload.get("alt")),
        title: non_empty_str(payload.get("title")),
        size: ImageSize {
            width: pixels_to_emu(any_num(payload.get("width")).unwrap_or(0.0)),
            height: pixels_to_emu(any_num(payload.get("height")).unwrap_or(0.0)),
        },
        original_size: None,
        wrap,
        position: None,
        transform: None,
        padding: None,
        crop: None,
        shape_type: non_empty_str(payload.get("shapeType")),
        opacity: None,
        decorative: None,
        no_change_aspect: any_bool(payload.get("noChangeAspect")),
        layout_in_cell: any_bool(payload.get("layoutInCell")),
        allow_overlap: any_bool(payload.get("allowOverlap")),
        hlink_href: non_empty_str(payload.get("hlinkHref")),
        outline: None,
        effects: None,
        rotation_bounds: None,
        hyperlink: None,
        effect_extent: None,
        horizontal_rule: any_bool(payload.get("horizontalRule")),
    };

    if let Some(raw_transform) = any_str(payload.get("transform")).filter(|s| !s.is_empty()) {
        let rotation = parse_rotate_deg(raw_transform).filter(|&r| r != 0.0);
        let flip_h = raw_transform.contains("scaleX(-1)").then_some(true);
        let flip_v = raw_transform.contains("scaleY(-1)").then_some(true);
        if rotation.is_some() || flip_h.is_some() || flip_v.is_some() {
            image.transform = Some(Transform2D {
                rotation,
                flip_h,
                flip_v,
            });
        }
    }

    if let Some(Any::Map(pos)) = payload.get("position")
        && let (Some(Any::Map(h)), Some(Any::Map(v))) = (pos.get("horizontal"), pos.get("vertical"))
    {
        image.position = Some(ImagePosition {
            use_simple_pos: None,
            simple_pos: None,
            relative_height: any_num(pos.get("relativeHeight")),
            behind_doc: None,
            hidden: None,
            locked: None,
            horizontal: PositionAxis {
                relative_to: non_empty_str(h.get("relativeTo"))
                    .unwrap_or_else(|| "column".to_owned()),
                alignment: non_empty_str(h.get("align")),
                pos_offset: any_num(h.get("posOffset")),
                offset: None,
            },
            vertical: PositionAxis {
                relative_to: non_empty_str(v.get("relativeTo"))
                    .unwrap_or_else(|| "paragraph".to_owned()),
                alignment: non_empty_str(v.get("align")),
                pos_offset: any_num(v.get("posOffset")),
                offset: None,
            },
        });
    }

    if let Some(border_width) = any_num(payload.get("borderWidth")).filter(|&w| w > 0.0) {
        let style = match any_str(payload.get("borderStyle")) {
            Some("dotted") => "dot",
            Some("dashed") => "dash",
            _ => "solid",
        };
        let color = non_empty_str(payload.get("borderColor")).map(|c| ColorValue {
            rgb: Some(c.replacen('#', "", 1)),
            ..ColorValue::default()
        });
        image.outline = Some(ShapeOutline {
            width: Some(pixels_to_emu(border_width)),
            color,
            gradient: None,
            style: Some(style.to_owned()),
            cap: None,
            join: None,
            head_end: None,
            tail_end: None,
        });
    }

    let crop = ImageCrop {
        top: any_num(payload.get("cropTop")),
        right: any_num(payload.get("cropRight")),
        bottom: any_num(payload.get("cropBottom")),
        left: any_num(payload.get("cropLeft")),
    };
    if crop.top.is_some() || crop.right.is_some() || crop.bottom.is_some() || crop.left.is_some() {
        image.crop = Some(crop);
    }

    if let Some(opacity) = any_num(payload.get("opacity")).filter(|&o| o < 1.0) {
        image.opacity = Some(opacity);
    }

    let padding = ImagePadding {
        top: any_num(payload.get("effectExtentTop")).map(pixels_to_emu),
        bottom: any_num(payload.get("effectExtentBottom")).map(pixels_to_emu),
        left: any_num(payload.get("effectExtentLeft")).map(pixels_to_emu),
        right: any_num(payload.get("effectExtentRight")).map(pixels_to_emu),
    };
    if padding.top.is_some()
        || padding.bottom.is_some()
        || padding.left.is_some()
        || padding.right.is_some()
    {
        image.padding = Some(padding);
    }

    Ok(image)
}

pub(super) fn image_run_from_payload(
    context: &ProjectionContext<'_, '_>,
    payload: &Attrs,
    attributes: &Attrs,
) -> Result<Run, ProjectionError> {
    let image = image_from_payload(context, payload)?;
    let attrs = runs::attributes(attributes)?;
    Ok(Run {
        node_type: RunType::Run,
        formatting: None,
        property_changes: None,
        content: vec![RunContent::Drawing {
            image: Box::new(image),
            drawing_properties: None,
        }],
        direction_scopes: decode(attrs.get("directionScopes"))?.unwrap_or_default(),
    })
}

fn stored_shape(
    context: &ProjectionContext<'_, '_>,
    value: Option<&Any>,
) -> Result<Option<Shape>, ProjectionError> {
    let Some(json) = any_str(value).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let Ok(mut parsed) = serde_json::from_str::<Value>(json) else {
        return Ok(None);
    };
    let Some(obj) = parsed.as_object_mut() else {
        return Ok(None);
    };
    if obj.get("type").and_then(Value::as_str) != Some("shape")
        || !obj.get("shapeType").is_some_and(Value::is_string)
    {
        return Ok(None);
    }
    if !obj.get("size").is_some_and(Value::is_object) {
        obj.insert(
            "size".to_owned(),
            serde_json::json!({ "width": 0, "height": 0 }),
        );
    }
    if json.contains("\"media:") {
        resolve_media_in_value(context, &mut parsed)?;
    }
    Ok(serde_json::from_value::<Shape>(parsed).ok())
}

fn replayed_run_properties(
    context: &mut ProjectionContext<'_, '_>,
    state: &StoryState,
    paragraph_attrs: &Attrs,
    payload: &Attrs,
    attributes: &Attrs,
) -> Result<Option<TextFormatting>, ProjectionError> {
    let Some(Any::Map(source)) = payload.get("sourceRun") else {
        return Ok(None);
    };
    let Some(Any::Map(seeded)) = source.get("attributes") else {
        return Ok(None);
    };
    let seeded_attrs: Attrs = seeded.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let seeded_props = runs::attributes(&seeded_attrs)?;
    let live_props = runs::attributes(attributes)?;
    let before = runs::direct_properties(&seeded_props);
    let current = runs::direct_properties(&live_props);
    let projected_fmt =
        runs::make_run_formatting(context, state, paragraph_attrs, &live_props, None)?;
    let projected: Map<String, Value> = match projected_fmt {
        Some(fmt) => match json_value(&fmt)? {
            Value::Object(map) => map,
            _ => Map::new(),
        },
        None => Map::new(),
    };
    let mut formatting: Map<String, Value> = match source.get("formatting") {
        Some(Any::Map(map)) => match json_value(map)? {
            Value::Object(obj) => obj,
            _ => Map::new(),
        },
        _ => Map::new(),
    };
    let keys: BTreeSet<&str> = before
        .keys()
        .chain(current.keys())
        .map(String::as_str)
        .collect();
    for key in keys {
        if same_option(before.get(key), current.get(key)) {
            continue;
        }
        match projected.get(key) {
            None => {
                formatting.remove(key);
            }
            Some(value) => {
                formatting.insert(key.to_owned(), value.clone());
            }
        }
    }
    if formatting.is_empty() {
        Ok(None)
    } else {
        decode(Some(&Value::Object(formatting)))
    }
}

pub(super) fn shape_run_from_payload(
    context: &mut ProjectionContext<'_, '_>,
    state: &StoryState,
    paragraph_attrs: &Attrs,
    payload: &Attrs,
    attributes: &Attrs,
) -> Result<Run, ProjectionError> {
    let mut shape = stored_shape(context, payload.get("shapeJson"))?.unwrap_or_else(|| {
        serde_json::from_value(serde_json::json!({
            "type": "shape",
            "shapeType": "rect",
            "size": { "width": 0, "height": 0 },
        }))
        .expect("default shape")
    });
    if let Some(id) = any_str(payload.get("textStory"))
        && crate::text_boxes::changed(context.txn, id).is_some()
        && let Some(body) = &mut shape.text_body
    {
        let projected = context.project_content_story(id, StoryState::default())?;
        if !projected.deferred.is_empty() {
            return Err(ProjectionError::InvalidInput(format!(
                "unsupported content in {id}"
            )));
        }
        body.content = projected
            .blocks
            .iter()
            .map(|block| {
                serde_json::to_value(block)
                    .map_err(|error| ProjectionError::InvalidInput(error.to_string()))
            })
            .collect::<Result<_, _>>()?;
    }
    if let Some(shape_type) = non_empty_str(payload.get("shapeType")) {
        shape.shape_type = shape_type;
    }
    if let Some(shape_id) = non_empty_str(payload.get("shapeId")) {
        shape.id = Some(shape_id);
    }
    if let Some(width) = any_num(payload.get("width")).filter(|&w| w != 0.0) {
        shape.size.width = pixels_to_emu(width);
    }
    if let Some(height) = any_num(payload.get("height")).filter(|&h| h != 0.0) {
        shape.size.height = pixels_to_emu(height);
    }
    if let Some(Any::Array(path)) = payload.get("geometryPath")
        && !path.is_empty()
    {
        let value = json_value(path)?;
        if let Ok(commands) = serde_json::from_value::<Vec<GeometryPathCommand>>(value) {
            shape.geometry_path = Some(commands);
        }
    }

    #[derive(Deserialize)]
    struct RawStop {
        position: f64,
        color: String,
    }

    if any_str(payload.get("fillType")) == Some("gradient")
        && let Some(stops_json) = any_str(payload.get("gradientStops"))
    {
        if let Ok(stops) = serde_json::from_str::<Vec<RawStop>>(stops_json) {
            let gradient_type =
                non_empty_str(payload.get("gradientType")).unwrap_or_else(|| "linear".to_owned());
            let angle = any_num(payload.get("gradientAngle")).filter(|&a| a != 0.0);
            shape.fill = Some(ShapeFill {
                fill_type: "gradient".to_owned(),
                color: None,
                gradient: Some(GradientFill {
                    gradient_type,
                    angle,
                    stops: stops
                        .into_iter()
                        .map(|stop| GradientStop {
                            position: stop.position,
                            color: ColorValue {
                                rgb: Some(stop.color.replacen('#', "", 1)),
                                ..ColorValue::default()
                            },
                        })
                        .collect(),
                }),
                pattern: None,
            });
        } else {
            let color =
                non_empty_str(payload.get("fillColor")).unwrap_or_else(|| "000000".to_owned());
            shape.fill = Some(ShapeFill {
                fill_type: "solid".to_owned(),
                color: Some(ColorValue {
                    rgb: Some(color.replacen('#', "", 1)),
                    ..ColorValue::default()
                }),
                gradient: None,
                pattern: None,
            });
        }
    } else if let Some(fill_color) = any_str(payload.get("fillColor")) {
        let fill_type =
            non_empty_str(payload.get("fillType")).unwrap_or_else(|| "solid".to_owned());
        shape.fill = Some(ShapeFill {
            fill_type,
            color: Some(ColorValue {
                rgb: Some(fill_color.replacen('#', "", 1)),
                ..ColorValue::default()
            }),
            gradient: None,
            pattern: None,
        });
    } else if any_str(payload.get("fillType")) == Some("none") {
        shape.fill = Some(ShapeFill::named("none"));
    }

    if let Some(outline_width) = any_num(payload.get("outlineWidth")).filter(|&w| w > 0.0) {
        let style = match any_str(payload.get("outlineStyle")) {
            Some("dotted") => "dot",
            Some("dashed") => "dash",
            _ => "solid",
        };
        let color = any_str(payload.get("outlineColor")).map(|c| ColorValue {
            rgb: Some(c.replacen('#', "", 1)),
            ..ColorValue::default()
        });
        shape.outline = Some(ShapeOutline {
            width: Some(pixels_to_emu(outline_width)),
            color,
            gradient: None,
            style: Some(style.to_owned()),
            cap: None,
            join: None,
            head_end: None,
            tail_end: None,
        });
    }

    let raw_transform = any_str(payload.get("transform")).unwrap_or("");
    let rotation = any_num(payload.get("rotation"))
        .or_else(|| parse_rotate_deg(raw_transform))
        .filter(|&r| r != 0.0);
    let flip_h = (any_bool(payload.get("flipH")) == Some(true)
        || raw_transform.contains("scaleX(-1)"))
    .then_some(true);
    let flip_v = (any_bool(payload.get("flipV")) == Some(true)
        || raw_transform.contains("scaleY(-1)"))
    .then_some(true);
    if rotation.is_some() || flip_h.is_some() || flip_v.is_some() {
        shape.transform = Some(Transform2D {
            rotation,
            flip_h,
            flip_v,
        });
    }

    crate::text_boxes::apply_geometry(&mut shape, |key| payload.get(key));
    let live_props = runs::attributes(attributes)?;
    let formatting = if shape.drawing_run_xml.is_some() {
        replayed_run_properties(context, state, paragraph_attrs, payload, attributes)?
    } else {
        runs::make_run_formatting(context, state, paragraph_attrs, &live_props, None)?
    };
    Ok(Run {
        node_type: RunType::Run,
        formatting,
        property_changes: None,
        content: vec![RunContent::Shape {
            shape: Box::new(shape),
            drawing_properties: None,
        }],
        direction_scopes: decode(live_props.get("directionScopes"))?.unwrap_or_default(),
    })
}

pub(super) fn opaque_drawing_run_from_payload(
    context: &mut ProjectionContext<'_, '_>,
    state: &StoryState,
    paragraph_attrs: &Attrs,
    payload: &Attrs,
    attributes: &Attrs,
) -> Result<Option<Run>, ProjectionError> {
    let (Some(kind), Some(xml)) = (
        non_empty_str(payload.get("kind")),
        non_empty_str(payload.get("xml")),
    ) else {
        return Ok(None);
    };
    let preview = match payload.get("preview") {
        Some(Any::Map(map)) => {
            let attrs: Attrs = map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            Some(Box::new(image_from_payload(context, &attrs)?))
        }
        _ => None,
    };
    let mut previews = Vec::new();
    if let Some(Any::Array(entries)) = payload.get("previews") {
        for entry in entries.iter() {
            if let Any::Map(map) = entry {
                let attrs: Attrs = map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                previews.push(image_from_payload(context, &attrs)?);
            }
        }
    }
    let text_box = stored_shape(context, payload.get("textBoxJson"))?.map(Box::new);
    let live_props = runs::attributes(attributes)?;
    let formatting = if kind == "drawingRun" {
        replayed_run_properties(context, state, paragraph_attrs, payload, attributes)?
    } else {
        runs::make_run_formatting(context, state, paragraph_attrs, &live_props, None)?
    };
    Ok(Some(Run {
        node_type: RunType::Run,
        formatting,
        property_changes: None,
        content: vec![RunContent::OpaqueDrawing {
            kind,
            xml,
            preview,
            previews,
            text_box,
            drawing_properties: None,
        }],
        direction_scopes: decode(live_props.get("directionScopes"))?.unwrap_or_default(),
    }))
}

pub(super) fn horizontal_rule_run(
    context: &mut ProjectionContext<'_, '_>,
    state: &StoryState,
    paragraph_attrs: &Attrs,
    payload: &Attrs,
    attributes: &Attrs,
) -> Result<Run, ProjectionError> {
    let Some(Any::Map(value)) = payload.get("rule") else {
        return Err(ProjectionError::InvalidInput(
            "Malformed horizontalRule embed payload".to_owned(),
        ));
    };
    let Some(height) = any_num(value.get("height")) else {
        return Err(ProjectionError::InvalidInput(
            "Malformed horizontalRule embed payload".to_owned(),
        ));
    };
    let width = match value.get("width") {
        None | Some(Any::Null | Any::Undefined) => None,
        other => Some(any_num(other).ok_or_else(|| {
            ProjectionError::InvalidInput("Malformed horizontalRule embed payload".to_owned())
        })?),
    };
    let width_percent = match value.get("widthPercent") {
        None | Some(Any::Null | Any::Undefined) => None,
        other => Some(any_num(other).ok_or_else(|| {
            ProjectionError::InvalidInput("Malformed horizontalRule embed payload".to_owned())
        })?),
    };
    let (Some(alignment), Some(no_shade), Some(color), Some(xml)) = (
        any_str(value.get("alignment")),
        any_bool(value.get("noShade")),
        any_str(value.get("color")),
        any_str(value.get("xml")),
    ) else {
        return Err(ProjectionError::InvalidInput(
            "Malformed horizontalRule embed payload".to_owned(),
        ));
    };
    let rule = HorizontalRule {
        width,
        width_percent,
        height,
        alignment: alignment.to_owned(),
        no_shade,
        color: color.to_owned(),
        xml: xml.to_owned(),
    };
    let live_props = runs::attributes(attributes)?;
    let formatting = runs::make_run_formatting(context, state, paragraph_attrs, &live_props, None)?;
    Ok(Run {
        node_type: RunType::Run,
        formatting,
        property_changes: None,
        content: vec![RunContent::HorizontalRule {
            rule: Box::new(rule),
        }],
        direction_scopes: decode(live_props.get("directionScopes"))?.unwrap_or_default(),
    })
}

pub(super) fn chart_run_from_payload(
    context: &ProjectionContext<'_, '_>,
    payload: &Attrs,
    attributes: &Attrs,
) -> Result<Option<Run>, ProjectionError> {
    let Some(json) = attr_string(payload, "chartJson").filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let Ok(mut value) = serde_json::from_str::<Value>(json) else {
        return Ok(None);
    };
    if json.contains("\"media:") {
        resolve_media_in_value(context, &mut value)?;
    }
    let Ok(mut chart) = serde_json::from_value::<Chart>(value) else {
        return Ok(None);
    };
    if chart.drawing_xml.is_none() {
        chart.drawing_xml = recover_chart_drawing_xml(
            context,
            chart.relationship_id.as_deref(),
            chart.path.as_deref(),
        );
        if chart.drawing_xml.is_none() {
            return Ok(None);
        }
    }
    let live_props = runs::attributes(attributes)?;
    Ok(Some(Run {
        node_type: RunType::Run,
        formatting: None,
        property_changes: None,
        content: vec![RunContent::Chart {
            chart: Box::new(chart),
            drawing_properties: None,
        }],
        direction_scopes: decode(live_props.get("directionScopes"))?.unwrap_or_default(),
    }))
}

fn recover_chart_drawing_xml(
    context: &ProjectionContext<'_, '_>,
    r_id: Option<&str>,
    path: Option<&str>,
) -> Option<String> {
    let matches_chart = |chart: &Chart| {
        (r_id.is_some() && chart.relationship_id.as_deref() == r_id)
            || (path.is_some() && chart.path.as_deref() == path)
    };
    for paragraph in context.source.paragraphs.values() {
        for content in &paragraph.content {
            if let ParagraphContent::Inline(InlineNode::Run(run)) = content {
                for entry in &run.content {
                    if let RunContent::Chart { chart, .. } = entry
                        && matches_chart(chart)
                        && let Some(xml) = &chart.drawing_xml
                    {
                        return Some(xml.clone());
                    }
                }
            }
        }
    }
    None
}

pub(super) fn restore_nested_ordinals(
    content: &mut [ParagraphContent],
    source: &[ParagraphContent],
) {
    fn collect_value(value: &Value, out: &mut Vec<Option<u64>>) {
        match value {
            Value::Array(items) => {
                for item in items {
                    collect_value(item, out);
                }
            }
            Value::Object(map) => {
                if map.get("type").and_then(Value::as_str) == Some("paragraph") {
                    out.push(map.get("sourceOrdinal").and_then(Value::as_u64));
                }
                for child in map.values() {
                    collect_value(child, out);
                }
            }
            _ => {}
        }
    }

    fn collect_source_shape(shape: &Shape, out: &mut Vec<Option<u64>>) {
        if let Some(body) = &shape.text_body {
            for item in &body.content {
                collect_value(item, out);
            }
        }
        if let Some(children) = &shape.children {
            for child in children {
                collect_source_shape(child, out);
            }
        }
    }

    fn collect_source_inline(node: &InlineNode, out: &mut Vec<Option<u64>>) {
        match node {
            InlineNode::Run(run) => {
                for entry in &run.content {
                    match entry {
                        RunContent::Shape { shape, .. } => collect_source_shape(shape, out),
                        RunContent::OpaqueDrawing {
                            text_box: Some(text_box),
                            ..
                        } => collect_source_shape(text_box, out),
                        _ => {}
                    }
                }
            }
            InlineNode::Hyperlink(link) => {
                for child in link
                    .structured_children
                    .as_deref()
                    .unwrap_or(&link.children)
                {
                    collect_source_inline(child, out);
                }
            }
            InlineNode::InlineSdt(sdt) => {
                for child in &sdt.content {
                    collect_source_inline(child, out);
                }
            }
            InlineNode::Tracked(tracked) => {
                for child in &tracked.content {
                    collect_source_inline(child, out);
                }
            }
            _ => {}
        }
    }

    fn count_value(value: &Value) -> usize {
        match value {
            Value::Array(items) => items.iter().map(count_value).sum(),
            Value::Object(map) => {
                let here =
                    usize::from(map.get("type").and_then(Value::as_str) == Some("paragraph"));
                here + map.values().map(count_value).sum::<usize>()
            }
            _ => 0,
        }
    }

    fn count_shape(shape: &Shape) -> usize {
        let body: usize = shape
            .text_body
            .iter()
            .flat_map(|b| &b.content)
            .map(count_value)
            .sum();
        let children: usize = shape.children.iter().flatten().map(count_shape).sum();
        body + children
    }

    fn count_inline(node: &InlineNode) -> usize {
        match node {
            InlineNode::Run(run) => run
                .content
                .iter()
                .map(|entry| match entry {
                    RunContent::Shape { shape, .. } => count_shape(shape),
                    RunContent::OpaqueDrawing {
                        text_box: Some(text_box),
                        ..
                    } => count_shape(text_box),
                    _ => 0,
                })
                .sum(),
            InlineNode::Hyperlink(link) => link
                .structured_children
                .as_deref()
                .unwrap_or(&link.children)
                .iter()
                .map(count_inline)
                .sum(),
            InlineNode::InlineSdt(sdt) => sdt.content.iter().map(count_inline).sum(),
            InlineNode::Tracked(tracked) => tracked.content.iter().map(count_inline).sum(),
            _ => 0,
        }
    }

    fn apply_value(value: &mut Value, ordinals: &mut std::slice::Iter<'_, Option<u64>>) {
        match value {
            Value::Array(items) => {
                for item in items {
                    apply_value(item, ordinals);
                }
            }
            Value::Object(map) => {
                if map.get("type").and_then(Value::as_str) == Some("paragraph")
                    && let Some(Some(ordinal)) = ordinals.next()
                {
                    map.insert("sourceOrdinal".to_owned(), Value::Number((*ordinal).into()));
                }
                for child in map.values_mut() {
                    apply_value(child, ordinals);
                }
            }
            _ => {}
        }
    }

    fn apply_shape(shape: &mut Shape, ordinals: &mut std::slice::Iter<'_, Option<u64>>) {
        if let Some(body) = &mut shape.text_body {
            for item in &mut body.content {
                apply_value(item, ordinals);
            }
        }
        if let Some(children) = &mut shape.children {
            for child in children {
                apply_shape(child, ordinals);
            }
        }
    }

    fn apply_inline(node: &mut InlineNode, ordinals: &mut std::slice::Iter<'_, Option<u64>>) {
        match node {
            InlineNode::Run(run) => {
                for entry in &mut run.content {
                    match entry {
                        RunContent::Shape { shape, .. } => apply_shape(shape, ordinals),
                        RunContent::OpaqueDrawing {
                            text_box: Some(text_box),
                            ..
                        } => apply_shape(text_box, ordinals),
                        _ => {}
                    }
                }
            }
            InlineNode::Hyperlink(link) => {
                let children = link
                    .structured_children
                    .as_mut()
                    .unwrap_or(&mut link.children);
                for child in children {
                    apply_inline(child, ordinals);
                }
            }
            InlineNode::InlineSdt(sdt) => {
                for child in &mut sdt.content {
                    apply_inline(child, ordinals);
                }
            }
            InlineNode::Tracked(tracked) => {
                for child in &mut tracked.content {
                    apply_inline(child, ordinals);
                }
            }
            _ => {}
        }
    }

    let mut source_ordinals = Vec::new();
    for item in source {
        match item {
            ParagraphContent::Inline(node) => collect_source_inline(node, &mut source_ordinals),
            ParagraphContent::Tracked(tracked) => {
                for child in &tracked.content {
                    collect_source_inline(child, &mut source_ordinals);
                }
            }
            _ => {}
        }
    }
    if !source_ordinals.iter().any(Option::is_some) {
        return;
    }
    let target_count: usize = content
        .iter()
        .map(|item| match item {
            ParagraphContent::Inline(node) => count_inline(node),
            ParagraphContent::Tracked(tracked) => tracked.content.iter().map(count_inline).sum(),
            _ => 0,
        })
        .sum();
    if target_count != source_ordinals.len() {
        return;
    }
    let mut iter = source_ordinals.iter();
    for item in content {
        match item {
            ParagraphContent::Inline(node) => apply_inline(node, &mut iter),
            ParagraphContent::Tracked(tracked) => {
                for child in &mut tracked.content {
                    apply_inline(child, &mut iter);
                }
            }
            _ => {}
        }
    }
}
