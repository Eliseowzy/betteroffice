use crate::shape_styles::SHAPE_STYLES;
use serde_json::Value;
use sha2::{Digest, Sha256};
use yrs::{Any, Map, Out, ReadTxn, Text, Transact, types::text::YChange};

const BASELINES: &str = "textStoryBaselines";

pub(crate) fn parent(id: &str) -> Option<&str> {
    let (parent, ordinal) = id.rsplit_once(":tx")?;
    ordinal.parse::<usize>().ok().map(|_| parent)
}

pub(crate) fn editable_paragraph(block: &Value) -> bool {
    fn supported(node: &Value) -> bool {
        matches!(
            node["type"].as_str(),
            Some("paragraph" | "run" | "text" | "tab" | "break" | "hyperlink")
        ) && node["content"]
            .as_array()
            .is_none_or(|content| content.iter().all(supported))
    }
    block["type"] == "paragraph" && supported(block)
}

fn fingerprint(txn: &impl ReadTxn, id: &str) -> Option<String> {
    let story = crate::story_text(txn, id)?;
    let mut digest = Sha256::new();
    for item in story.diff(txn, YChange::identity) {
        let segment = crate::StorySegment {
            content: crate::segment_content(item.insert, txn),
            attributes: crate::ordered_attrs(item.attributes.as_deref()),
        };
        let value = crate::identity::segment_value(&segment);
        digest.update(value.to_string());
        digest.update(b"\n");
    }
    Some(format!("{:x}", digest.finalize()))
}

pub(crate) fn seed_baselines<'a>(
    doc: &crate::EditingDoc,
    stories: impl Iterator<Item = &'a String>,
) {
    let txn = doc.yrs_doc().transact();
    let baselines: std::collections::BTreeMap<_, _> = stories
        .filter(|id| parent(id).is_some())
        .filter_map(|id| Some((id.clone(), fingerprint(&txn, id)?)))
        .collect();
    drop(txn);
    let entry = (!baselines.is_empty()).then(|| {
        let digest = Sha256::digest(serde_json::to_vec(&baselines).unwrap());
        let client = u64::from_le_bytes(digest[..8].try_into().unwrap()) & ((1 << 53) - 1);
        (
            client,
            Any::Map(std::sync::Arc::new(
                baselines
                    .into_iter()
                    .map(|(k, v)| (k, Any::from(v)))
                    .collect(),
            )),
        )
    });
    crate::seed::seed_entry(doc, SHAPE_STYLES, BASELINES, entry);
}

pub(crate) fn changed(txn: &impl ReadTxn, id: &str) -> Option<String> {
    parent(id)?;
    let Out::Any(Any::Map(baselines)) = txn.get_map(SHAPE_STYLES)?.get(txn, BASELINES)? else {
        return None;
    };
    let Any::String(before) = baselines.get(id)? else {
        return None;
    };
    let digest = fingerprint(txn, id)?;
    (digest != before.as_ref()).then_some(digest)
}

use crate::bridge::any_number;
use docx_parse::shape::Shape;

pub(crate) fn geometry_key(key: &str) -> bool {
    matches!(
        key,
        "widthEmu"
            | "heightEmu"
            | "shapeRotation"
            | "shapeLayer"
            | "wrapType"
            | "position"
            | "guide:adj"
            | "guide:adj1"
            | "guide:adj2"
            | "guide:adj3"
    )
}

pub(crate) fn valid_geometry(key: &str, value: &Any) -> bool {
    if !geometry_key(key) {
        return false;
    }
    match key {
        "wrapType" => {
            matches!(value,Any::String(w) if matches!(w.as_ref(),"inline"|"square"|"through"|"tight"|"topAndBottom"|"behind"|"inFront"))
        }
        "position" => position(value).is_some(),
        _ => any_number(value).is_some_and(|n| {
            n.is_finite()
                && match key {
                    "widthEmu" | "heightEmu" => n > 0.0 && n <= 2_147_483_647.0,
                    "shapeLayer" => (0.0..=u32::MAX as f64).contains(&n),
                    "shapeRotation" => n.abs() <= 360.0,
                    _ => n.abs() <= 100.0,
                }
        }),
    }
}

fn position(value: &Any) -> Option<docx_parse::image::ImagePosition> {
    serde_json::from_value(serde_json::to_value(value).ok()?).ok()
}

pub(crate) fn apply_geometry<'a>(shape: &mut Shape, get: impl Fn(&str) -> Option<&'a Any>) {
    let read = |key: &str| get(key).filter(|v| valid_geometry(key, v));
    let num = |key: &str| read(key).and_then(any_number);
    let width = num("widthEmu");
    let height = num("heightEmu");
    if let Some(w) = width {
        shape.size.width = w;
    }
    if let Some(h) = height {
        shape.size.height = h;
    }
    if let Some(angle) = num("shapeRotation") {
        shape
            .transform
            .get_or_insert_with(Default::default)
            .rotation = Some(angle);
    }
    if let Some(mut pos) = read("position").and_then(position) {
        if let Some(old) = &shape.position {
            pos.relative_height = pos.relative_height.or(old.relative_height);
            pos.behind_doc = pos.behind_doc.or(old.behind_doc);
        }
        shape.position = Some(pos);
    }
    if let Some(Any::String(wrap)) = read("wrapType") {
        shape
            .wrap
            .get_or_insert_with(|| {
                serde_json::from_value(serde_json::json!({"type":"inline"})).unwrap()
            })
            .wrap_type = wrap.to_string();
        if wrap.as_ref() == "inline" {
            shape.position = None;
        } else {
            let pos=shape.position.get_or_insert_with(||serde_json::from_value(serde_json::json!({
                "horizontal":{"relativeTo":"column","posOffset":0},"vertical":{"relativeTo":"paragraph","posOffset":0}
            })).unwrap());
            pos.behind_doc = Some(wrap.as_ref() == "behind");
        }
    }
    if let Some(z) = num("shapeLayer") {
        shape.relative_height = Some(z);
        if let Some(pos) = &mut shape.position {
            pos.relative_height = Some(z);
        }
    }
    let mut adjusted = false;
    for name in ["adj", "adj1", "adj2", "adj3"] {
        if let Some(value) = num(&format!("guide:{name}")) {
            shape.preset_adjustments.insert(name.into(), value);
            adjusted = true;
        }
    }
    if (adjusted || width.is_some() || height.is_some())
        && shape.custom_geometry.is_none()
        && shape.size.height > 0.0
        && let Some(path) = docx_parse::drawingml::preset_outline(
            &shape.shape_type,
            &shape.preset_adjustments.clone().into_iter().collect(),
            shape.size.width / shape.size.height,
        )
    {
        shape.geometry_path = Some(path);
    }
}

pub(crate) fn project_placement(
    txn: &impl ReadTxn,
    parent_story: &str,
    payload: &mut std::collections::BTreeMap<String, Any>,
) -> Result<(), serde_json::Error> {
    if payload.keys().any(|key| geometry_key(key))
        && let Some(Any::String(source)) = payload.get("shapeJson")
    {
        let mut shape: Shape = serde_json::from_str(source)?;
        apply_geometry(&mut shape, |key| payload.get(key));
        payload.insert(
            "shapeJson".into(),
            Any::from(serde_json::to_string(&shape)?),
        );
    }
    if let Some(Any::String(id)) = payload.get("textStory")
        && (parent(id) != Some(parent_story) || changed(txn, id).is_none())
    {
        payload.remove("textStory");
    }
    Ok(())
}

pub(crate) fn placement(
    payload: &std::collections::BTreeMap<String, Any>,
) -> Option<std::collections::BTreeMap<String, Any>> {
    let Any::String(source) = payload.get("shapeJson")? else {
        return None;
    };
    let mut shape: Shape = serde_json::from_str(source).ok()?;
    if shape.children.is_some()
        || shape
            .position
            .as_ref()
            .is_some_and(|p| p.locked == Some(true))
    {
        return None;
    }
    apply_geometry(&mut shape, |key| payload.get(key));
    let mut props = std::collections::BTreeMap::new();
    if let Some(id) = payload.get("textStory") {
        props.insert("textStory".into(), id.clone());
    }
    let wrap = shape
        .wrap
        .as_ref()
        .map(|wrap| wrap.wrap_type.as_str())
        .unwrap_or(if shape.position.is_some() {
            "inFront"
        } else {
            "inline"
        });
    props.insert("wrapType".into(), Any::from(wrap.to_owned()));
    let mut guides = ooxml_drawingml::preset_geometry_default_adjustments(&shape.shape_type);
    guides.extend(shape.preset_adjustments);
    let mut handles = vec![];
    let mut handle = |x: &str, y: &str, base: f64, short: bool| {
        let coord = |name: &str| guides.get(name).copied().unwrap_or(0.0);
        handles.push(
            serde_json::json!({"x":x,"y":y,"dx":coord(x),"dy":coord(y),"base":base,"short":short}),
        );
    };
    match shape.shape_type.as_str() {
        "wedgeRectCallout" | "wedgeRoundRectCallout" | "wedgeEllipseCallout" | "cloudCallout" => {
            handle("adj1", "adj2", 0.5, false);
            if shape.shape_type == "wedgeRoundRectCallout" {
                handle("adj3", "", 0.0, true);
            }
        }
        "roundRect" | "parallelogram" | "trapezoid" | "hexagon" | "octagon" => {
            handle("adj", "", 0.0, true)
        }
        "triangle" | "isosTriangle" => handle("adj", "", 0.0, false),
        _ => {}
    }
    props.insert("shapePreset".into(), Any::from(shape.shape_type));
    props.insert(
        "handles".into(),
        Any::from_json(&serde_json::to_string(&handles).ok()?).ok()?,
    );
    Some(props)
}
