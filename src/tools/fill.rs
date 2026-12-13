//! `fill` — bucket fill from a seed point, or a solid fill masked by selection geometry.

use crate::color::Color;
use crate::error::{ToolError, ToolResult};
use crate::json::{point as parse_point, Args};
use crate::tools::selection::shape_from_object;
use crate::tools::{color_schema, document_id_schema, layer_id_schema, Ctx, Tool};
use paint_core::{BucketFill, Selection, SelectionOperation};
use serde_json::{json, Value};

pub fn tool() -> Tool {
    Tool {
        name: "fill",
        description: "Fill the active pixel layer. Two modes: an editable flood fill from a seed \
                      point (bucket semantics), or a solid fill restricted to a selection geometry. \
                      The kernel applies the active selection as a coverage mask, so the selection \
                      route reuses the document's own mask instead of a private one.",
        input_schema: schema,
        handler: run,
    }
}

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "layer_id": layer_id_schema("Target pixel layer. Defaults to the active layer."),
            "color": color_schema(),
            "opacity": { "type": "number", "minimum": 0, "maximum": 1, "default": 1 },
            "tolerance": {
                "type": "integer",
                "minimum": 0,
                "maximum": 255,
                "default": 32,
                "description": "Seed colour tolerance. Ignored (fixed at 255) when `selection` is used, \
                                so the whole masked region fills."
            },
            "point": {
                "type": "object",
                "properties": { "x": { "type": "number" }, "y": { "type": "number" } },
                "required": ["x", "y"],
                "additionalProperties": false,
                "description": "Flood-fill seed in document pixels."
            },
            "selection": {
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["rectangle", "ellipse", "lasso"] },
                    "x": { "type": "number" },
                    "y": { "type": "number" },
                    "width": { "type": "number" },
                    "height": { "type": "number" },
                    "points": {
                        "type": "array",
                        "items": {
                            "type": "array",
                            "items": { "type": "number" },
                            "minItems": 2,
                            "maxItems": 2
                        },
                        "description": "Closed lasso path in document pixels."
                    },
                    "antialias": { "type": "boolean", "default": true },
                    "feather": { "type": "number", "minimum": 0, "maximum": 1000, "default": 0 }
                },
                "required": ["kind"],
                "additionalProperties": false,
                "description": "Region to fill. Replaces the document selection, then fills it."
            }
        },
        "required": ["document_id", "color"],
        "additionalProperties": false
    })
}

fn run(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&[
        "document_id",
        "layer_id",
        "color",
        "opacity",
        "tolerance",
        "point",
        "selection",
        "antialias",
    ])?;
    let document_id = args.str("document_id")?.to_owned();
    let layer_id = if args.has("layer_id") {
        Some(args.u64("layer_id")?)
    } else {
        None
    };
    let color = Color::parse(args.require("color")?, "color")?.pixel()?;
    let opacity = args.opt_f64("opacity", 0.0, 1.0)?.unwrap_or(1.0) as f32;
    let tolerance = args.opt_u32("tolerance", 0, 255, 32)?;

    let has_point = args.has("point");
    let has_selection = args.has("selection");
    if has_point == has_selection {
        return Err(ToolError::invalid(
            "point",
            "supply exactly one of `point` (flood fill) or `selection` (masked solid fill)",
        ));
    }

    let seed: (f64, f64);
    let mut selection: Option<Selection> = None;
    let mut warnings: Vec<String> = Vec::new();

    if has_point {
        seed = parse_point(args.require("point")?, "point")?;
    } else {
        let spec = args.object("selection")?;
        let (shape, center) = shape_from_object(&spec, "selection", ctx.limits.max_points)?;
        let entry = ctx.doc(&document_id)?;
        let (w, h) = entry.doc.dimensions();
        selection = Some(
            entry
                .doc
                .selection()
                .apply(shape, SelectionOperation::Replace, w, h)?,
        );
        seed = center;
        warnings.push(
            "the fill selection replaced the document selection and stays active afterwards"
                .to_owned(),
        );
    }

    let (sx, sy) = seed;
    let (w, h) = {
        let entry = ctx.doc(&document_id)?;
        entry.doc.dimensions()
    };
    if sx < 0.0 || sy < 0.0 || sx >= f64::from(w) || sy >= f64::from(h) {
        return Err(ToolError::invalid(
            "point",
            format!("seed ({sx}, {sy}) is outside the {w}x{h} canvas"),
        ));
    }

    let entry = ctx.doc_mut(&document_id)?;
    entry.activate_layer(layer_id)?;
    if let Some(selection) = selection {
        entry.doc.set_selection(selection)?;
    }

    let changed = entry.doc.bucket_fill(BucketFill {
        x: sx as u32,
        y: sy as u32,
        color,
        opacity,
        tolerance: if has_selection { 255 } else { tolerance },
        antialias: has_selection || args.opt_bool("antialias", true)?,
        contiguous: !has_selection,
        all_layers: false,
    })?;

    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "layer_id": entry.doc.active_layer(),
        "changed": changed,
        "mode": if has_selection { "selection" } else { "flood" },
        "seed": { "x": sx, "y": sy },
        "tolerance": if has_selection { 255 } else { tolerance },
        "revision": entry.doc.revision(),
        "warnings": warnings,
    }))
}
