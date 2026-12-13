//! `selection_*` — rectangle, ellipse, lasso, magic wand, clear.
//!
//! Selections are real kernel state (`paint_core::Selection`): every later
//! paint, fill and liquify command is clipped by them, and they are undoable.

use crate::error::{ToolError, ToolResult};
use crate::json::{point as parse_point, Args};
use crate::tools::{document_id_schema, operation_schema, parse_operation, Ctx, Tool};
use paint_core::{
    HistoryAction, Selection, SelectionKind, SelectionOperation, SelectionShape, WandSelection,
};
use serde_json::{json, Value};

pub fn rectangle_tool() -> Tool {
    Tool {
        name: "selection_rectangle",
        description: "Build a rectangular selection (geometric coverage, optional feather).",
        input_schema: rect_schema,
        handler: |ctx, args| rect_like(ctx, args, SelectionKind::Rectangle),
    }
}

pub fn ellipse_tool() -> Tool {
    Tool {
        name: "selection_ellipse",
        description: "Build an elliptical selection inside the given bounding box.",
        input_schema: rect_schema,
        handler: |ctx, args| rect_like(ctx, args, SelectionKind::Ellipse),
    }
}

pub fn lasso_tool() -> Tool {
    Tool {
        name: "selection_lasso",
        description:
            "Build a closed polygon (lasso) selection from a point path. The path is closed \
                      automatically; 3..=4096 points, document pixels.",
        input_schema: lasso_schema,
        handler: lasso,
    }
}

pub fn wand_tool() -> Tool {
    Tool {
        name: "selection_wand",
        description: "Magic-wand selection around a seed pixel, using the kernel's own colour-region \
                      discovery. `sample_size` accepts the kernel's odd values (1,3,5,11,31,51,101).",
        input_schema: wand_schema,
        handler: wand,
    }
}

pub fn clear_tool() -> Tool {
    Tool {
        name: "selection_clear",
        description: "Disable the active selection (equivalent to select-all-then-invert).",
        input_schema: clear_schema,
        handler: clear,
    }
}

fn rect_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "x": { "type": "number" },
            "y": { "type": "number" },
            "width": { "type": "number", "exclusiveMinimum": 0 },
            "height": { "type": "number", "exclusiveMinimum": 0 },
            "antialias": { "type": "boolean", "default": true },
            "feather": { "type": "number", "minimum": 0, "maximum": 1000, "default": 0 },
            "operation": operation_schema()
        },
        "required": ["document_id", "x", "y", "width", "height"],
        "additionalProperties": false
    })
}

fn lasso_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "points": {
                "type": "array",
                "minItems": 3,
                "maxItems": 4096,
                "items": {
                    "type": "array",
                    "items": { "type": "number" },
                    "minItems": 2,
                    "maxItems": 2
                },
                "description": "Open path; the kernel closes it."
            },
            "antialias": { "type": "boolean", "default": true },
            "feather": { "type": "number", "minimum": 0, "maximum": 1000, "default": 0 },
            "operation": operation_schema()
        },
        "required": ["document_id", "points"],
        "additionalProperties": false
    })
}

fn wand_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "x": { "type": "integer", "minimum": 0 },
            "y": { "type": "integer", "minimum": 0 },
            "tolerance": { "type": "integer", "minimum": 0, "maximum": 255, "default": 32 },
            "sample_size": {
                "type": "integer",
                "enum": [1, 3, 5, 11, 31, 51, 101],
                "default": 1
            },
            "antialias": { "type": "boolean", "default": true },
            "contiguous": { "type": "boolean", "default": true },
            "all_layers": { "type": "boolean", "default": false },
            "operation": {
                "type": "string",
                "enum": ["replace", "add", "subtract", "intersect"],
                "default": "replace"
            }
        },
        "required": ["document_id", "x", "y"],
        "additionalProperties": false
    })
}

fn clear_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "document_id": document_id_schema() },
        "required": ["document_id"],
        "additionalProperties": false
    })
}

fn rect_like(ctx: &mut Ctx<'_>, args: Args, kind: SelectionKind) -> ToolResult<Value> {
    args.deny_unknown(&[
        "document_id",
        "x",
        "y",
        "width",
        "height",
        "antialias",
        "feather",
        "operation",
    ])?;
    let document_id = args.str("document_id")?.to_owned();
    let x = args.f64("x", -2_000_000.0, 2_000_000.0)?;
    let y = args.f64("y", -2_000_000.0, 2_000_000.0)?;
    let width = args.f64("width", f64::MIN_POSITIVE, 2_000_000.0)?;
    let height = args.f64("height", f64::MIN_POSITIVE, 2_000_000.0)?;
    let antialias = args.opt_bool("antialias", true)?;
    let feather = args.opt_f64("feather", 0.0, 1000.0)?.unwrap_or(0.0);
    let operation = parse_operation(args.opt_str("operation")?)?;

    let mut shape = SelectionShape::geometry(kind, x, y, width, height, antialias);
    shape.feather = feather;
    let center = (x + width / 2.0, y + height / 2.0);
    apply_shape(
        ctx,
        &document_id,
        shape,
        operation,
        center,
        kind_label(kind),
    )
}

fn lasso(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["document_id", "points", "antialias", "feather", "operation"])?;
    let document_id = args.str("document_id")?.to_owned();
    let items = args.array("points")?;
    if items.len() < 3 || items.len() > 4096 {
        return Err(ToolError::invalid(
            "points",
            "a lasso path needs 3..=4096 points",
        ));
    }
    let mut points = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        points.push(parse_point(item, &format!("points[{index}]"))?);
    }
    let antialias = args.opt_bool("antialias", true)?;
    let feather = args.opt_f64("feather", 0.0, 1000.0)?.unwrap_or(0.0);
    let operation = parse_operation(args.opt_str("operation")?)?;

    let center = centroid(&points);
    let path: Vec<[f64; 2]> = points.iter().map(|(x, y)| [*x, *y]).collect();
    let shape = SelectionShape::polygon(path, antialias, feather)?;
    apply_shape(ctx, &document_id, shape, operation, center, "lasso")
}

fn wand(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&[
        "document_id",
        "x",
        "y",
        "tolerance",
        "sample_size",
        "antialias",
        "contiguous",
        "all_layers",
        "operation",
    ])?;
    let document_id = args.str("document_id")?.to_owned();
    let x = args.u32("x", 0, super::MAX_EDGE)?;
    let y = args.u32("y", 0, super::MAX_EDGE)?;
    let sample_size = args.opt_u32("sample_size", 1, 101, 1)?;
    let operation = parse_operation(args.opt_str("operation")?)?;
    if operation == SelectionOperation::Invert {
        return Err(ToolError::invalid(
            "operation",
            "the kernel wand rejects `invert`; use selection_* with operation=invert instead",
        ));
    }

    let entry = ctx.doc_mut(&document_id)?;
    let (width, height) = entry.doc.dimensions();
    if x >= width || y >= height {
        return Err(ToolError::invalid(
            "x",
            format!("seed ({x}, {y}) is outside the {width}x{height} canvas"),
        ));
    }
    entry.doc.select_wand(WandSelection {
        x,
        y,
        sample_size,
        tolerance: args.opt_u32("tolerance", 0, 255, 32)?,
        antialias: args.opt_bool("antialias", true)?,
        contiguous: args.opt_bool("contiguous", true)?,
        all_layers: args.opt_bool("all_layers", false)?,
        operation,
    })?;

    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "kind": "wand",
        "sample_size": sample_size,
        "selection": selection_state(entry.doc.selection()),
        "revision": entry.doc.revision(),
    }))
}

fn clear(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["document_id"])?;
    let document_id = args.str("document_id")?.to_owned();
    let entry = ctx.doc_mut(&document_id)?;
    entry.doc.set_selection(Selection::default())?;
    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "selection": selection_state(entry.doc.selection()),
        "revision": entry.doc.revision(),
    }))
}

fn apply_shape(
    ctx: &mut Ctx<'_>,
    document_id: &str,
    shape: SelectionShape,
    operation: SelectionOperation,
    center: (f64, f64),
    kind: &str,
) -> ToolResult<Value> {
    let entry = ctx.doc_mut(document_id)?;
    entry
        .doc
        .set_selection_path(shape, operation, HistoryAction::Selection)?;
    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "kind": kind,
        "center": { "x": center.0, "y": center.1 },
        "selection": selection_state(entry.doc.selection()),
        "revision": entry.doc.revision(),
    }))
}

fn selection_state(selection: &Selection) -> Value {
    let last = selection.steps().last().map(|step| {
        step.shape.as_ref().map(|shape| {
            json!({
                "kind": match shape.kind {
                    SelectionKind::Rectangle => "rectangle",
                    SelectionKind::Ellipse => "ellipse",
                    SelectionKind::Polygon => "lasso",
                    SelectionKind::Mask => "mask",
                },
                "bounds": { "x": shape.x, "y": shape.y, "width": shape.width, "height": shape.height },
                "feather": shape.feather,
                "antialias": shape.antialias,
            })
        })
    });
    json!({
        "enabled": selection.enabled(),
        "steps": selection.steps().len(),
        "last": last.flatten(),
    })
}

fn centroid(points: &[(f64, f64)]) -> (f64, f64) {
    let count = points.len().max(1) as f64;
    let sum = points
        .iter()
        .fold((0.0, 0.0), |acc, (x, y)| (acc.0 + x, acc.1 + y));
    (sum.0 / count, sum.1 / count)
}

fn kind_label(kind: SelectionKind) -> &'static str {
    match kind {
        SelectionKind::Rectangle => "rectangle",
        SelectionKind::Ellipse => "ellipse",
        SelectionKind::Polygon => "lasso",
        SelectionKind::Mask => "mask",
    }
}

/// Shared geometry decoder used by `fill` (and reusable by future tools).
pub fn shape_from_object(
    spec: &Args,
    field: &str,
    _max_points: usize,
) -> ToolResult<(SelectionShape, (f64, f64))> {
    let kind = spec.str("kind")?;
    let antialias = spec.opt_bool("antialias", true)?;
    let feather = spec.opt_f64("feather", 0.0, 1000.0)?.unwrap_or(0.0);

    match kind {
        "rectangle" | "ellipse" => {
            spec.deny_unknown(&["kind", "x", "y", "width", "height", "antialias", "feather"])?;
            let x = spec.f64("x", -2_000_000.0, 2_000_000.0)?;
            let y = spec.f64("y", -2_000_000.0, 2_000_000.0)?;
            let width = spec.f64("width", f64::MIN_POSITIVE, 2_000_000.0)?;
            let height = spec.f64("height", f64::MIN_POSITIVE, 2_000_000.0)?;
            let kind = if kind == "rectangle" {
                SelectionKind::Rectangle
            } else {
                SelectionKind::Ellipse
            };
            let mut shape = SelectionShape::geometry(kind, x, y, width, height, antialias);
            shape.feather = feather;
            Ok((shape, (x + width / 2.0, y + height / 2.0)))
        }
        "lasso" => {
            spec.deny_unknown(&["kind", "points", "antialias", "feather"])?;
            let items = spec.array("points")?;
            if items.len() < 3 || items.len() > 4096 {
                return Err(ToolError::invalid(
                    format!("{field}.points"),
                    "a lasso path needs 3..=4096 points",
                ));
            }
            let mut points = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                points.push(parse_point(item, &format!("{field}.points[{index}]"))?);
            }
            let center = centroid(&points);
            let path: Vec<[f64; 2]> = points.iter().map(|(x, y)| [*x, *y]).collect();
            let shape = SelectionShape::polygon(path, antialias, feather)?;
            Ok((shape, center))
        }
        other => Err(ToolError::invalid(
            format!("{field}.kind"),
            format!("unknown selection kind {other:?}"),
        )
        .with_details(json!({ "accepted": ["rectangle", "ellipse", "lasso"] }))),
    }
}
