//! `transform` and `liquify` — geometric and mesh deformation.
//!
//! Both use the kernel's session lifecycle (begin → update/dab → commit) so a
//! failure can be cancelled without leaving half-applied pixels, and both land
//! in history as one undoable command.

use crate::error::{ToolError, ToolResult};
use crate::json::{point as parse_point, Args};
use crate::tools::{document_id_schema, layer_id_schema, point_schema, Ctx, Tool};
use paint_core::{InputPoint, LiquifyDab, TransformGeometry};
use serde_json::{json, Value};

pub fn transform_tool() -> Tool {
    Tool {
        name: "transform",
        description: "Apply an affine transform to a layer. The 2x3 matrix [a b c; d e f] maps the \
                      layer's current quad in document space: x' = a*x + b*y + c, y' = d*x + e*y + f. \
                      Implemented as a kernel transform session committed as one history command.",
        input_schema: transform_schema,
        handler: transform,
    }
}

pub fn liquify_tool() -> Tool {
    Tool {
        name: "liquify",
        description:
            "Apply one liquify dab (push, bloat, twirl or reconstruct) at a document point. \
                      Radius and strength follow the kernel's own 0.5..=7500 px / 0.01..=1 ranges.",
        input_schema: liquify_schema,
        handler: liquify,
    }
}

fn transform_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "layer_id": layer_id_schema("Target pixel layer. Defaults to the active layer."),
            "matrix": {
                "type": "object",
                "properties": {
                    "a": { "type": "number", "default": 1 },
                    "b": { "type": "number", "default": 0 },
                    "c": { "type": "number", "default": 0 },
                    "d": { "type": "number", "default": 0 },
                    "e": { "type": "number", "default": 1 },
                    "f": { "type": "number", "default": 0 }
                },
                "additionalProperties": false,
                "description": "Row-major affine matrix in document pixels."
            },
            "interpolation": {
                "type": "integer",
                "minimum": 0,
                "maximum": 5,
                "default": 2,
                "description": "Kernel resampling mode: 0 nearest, 1 linear, 2 cubic, 3 smoother, \
                                4 sharper, 5 automatic."
            }
        },
        "required": ["document_id", "matrix"],
        "additionalProperties": false
    })
}

fn liquify_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "layer_id": layer_id_schema("Target pixel layer. Defaults to the active layer."),
            "tool": {
                "type": "string",
                "enum": ["push", "bloat", "twirl", "reconstruct"],
                "default": "push"
            },
            "center": point_schema(),
            "displacement": {
                "type": "object",
                "properties": { "dx": { "type": "number" }, "dy": { "type": "number" } },
                "additionalProperties": false,
                "description": "Push direction in document pixels."
            },
            "radius": { "type": "number", "minimum": 0.5, "maximum": 7500, "default": 64 },
            "strength": { "type": "number", "minimum": 0.01, "maximum": 1, "default": 0.5 },
            "density": { "type": "number", "minimum": 0.01, "maximum": 1, "default": 0.5 },
            "speed": { "type": "number", "minimum": 0.01, "maximum": 1, "default": 0.5 },
            "pressure": { "type": "number", "minimum": 0, "maximum": 1, "default": 1 },
            "elapsed_ms": { "type": "number", "minimum": 0, "maximum": 250, "default": 16 }
        },
        "required": ["document_id", "center"],
        "additionalProperties": false
    })
}

fn transform(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["document_id", "layer_id", "matrix", "interpolation"])?;
    let document_id = args.str("document_id")?.to_owned();
    let layer_id = if args.has("layer_id") {
        Some(args.u64("layer_id")?)
    } else {
        None
    };
    let matrix = args.object("matrix")?;
    matrix.deny_unknown(&["a", "b", "c", "d", "e", "f"])?;
    let a = matrix.opt_f64("a", -1.0e6, 1.0e6)?.unwrap_or(1.0);
    let b = matrix.opt_f64("b", -1.0e6, 1.0e6)?.unwrap_or(0.0);
    let c = matrix.opt_f64("c", -2.0e6, 2.0e6)?.unwrap_or(0.0);
    let d = matrix.opt_f64("d", -1.0e6, 1.0e6)?.unwrap_or(0.0);
    let e = matrix.opt_f64("e", -1.0e6, 1.0e6)?.unwrap_or(1.0);
    let f = matrix.opt_f64("f", -2.0e6, 2.0e6)?.unwrap_or(0.0);
    let interpolation = args.opt_u32("interpolation", 0, 5, 2)?;

    if (a * e - b * d).abs() < 1.0e-9 {
        return Err(ToolError::invalid(
            "matrix",
            "matrix is singular (determinant 0); the kernel rejects degenerate transforms",
        ));
    }

    let entry = ctx.doc_mut(&document_id)?;
    let layer = entry.activate_layer(layer_id)?;
    entry.doc.begin_transform_layers(&[layer])?;

    let geometry = entry.doc.transform_geometry().ok_or_else(|| {
        ToolError::new(
            crate::error::INVALID_STATE,
            "kernel did not open a transform session",
        )
    })?;

    // Current quad in document space: p0 top-left, p3 top-right, p15
    // bottom-right, p12 bottom-left (see TransformGeometry::map).
    let quad = [
        geometry.points[0],
        geometry.points[3],
        geometry.points[15],
        geometry.points[12],
    ];
    let mapped: Vec<[f64; 2]> = quad
        .iter()
        .map(|[x, y]| [a * x + b * y + c, d * x + e * y + f])
        .collect();

    let mut next = TransformGeometry {
        points: std::array::from_fn(|_| [0.0, 0.0]),
        warp: false,
        skew_h: 0.0,
        skew_v: 0.0,
        interpolation,
    };
    for row in 0..4usize {
        for col in 0..4usize {
            let u = col as f64 / 3.0;
            let v = row as f64 / 3.0;
            let top = lerp(mapped[0], mapped[1], u);
            let bottom = lerp(mapped[3], mapped[2], u);
            next.points[row * 4 + col] = lerp(top, bottom, v);
        }
    }

    if let Err(error) = entry.doc.update_transform(next) {
        let _ = entry.doc.cancel_transform();
        return Err(error.into());
    }
    let committed = match entry.doc.commit_transform() {
        Ok(changed) => changed,
        Err(error) => {
            let _ = entry.doc.cancel_transform();
            return Err(error.into());
        }
    };

    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "layer_id": layer,
        "committed": committed,
        "matrix": { "a": a, "b": b, "c": c, "d": d, "e": e, "f": f },
        "quad": mapped.iter().map(|[x, y]| json!({ "x": x, "y": y })).collect::<Vec<_>>(),
        "revision": entry.doc.revision(),
    }))
}

fn liquify(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&[
        "document_id",
        "layer_id",
        "tool",
        "center",
        "displacement",
        "radius",
        "strength",
        "density",
        "speed",
        "pressure",
        "elapsed_ms",
    ])?;
    let document_id = args.str("document_id")?.to_owned();
    let layer_id = if args.has("layer_id") {
        Some(args.u64("layer_id")?)
    } else {
        None
    };
    let tool = match args.opt_str("tool")?.unwrap_or("push") {
        "push" => 0,
        "bloat" => 1,
        "twirl" => 2,
        "reconstruct" => 3,
        other => {
            return Err(
                ToolError::invalid("tool", format!("unknown liquify tool {other:?}"))
                    .with_details(json!({ "accepted": ["push", "bloat", "twirl", "reconstruct"] })),
            )
        }
    };
    let (cx, cy) = parse_point(args.require("center")?, "center")?;
    let (dx, dy) = match args.opt_object("displacement")? {
        Some(displacement) => {
            displacement.deny_unknown(&["dx", "dy"])?;
            (
                displacement.opt_f64("dx", -2.0e6, 2.0e6)?.unwrap_or(0.0),
                displacement.opt_f64("dy", -2.0e6, 2.0e6)?.unwrap_or(0.0),
            )
        }
        None => (0.0, 0.0),
    };
    let radius = args.opt_f64("radius", 0.5, 7500.0)?.unwrap_or(64.0) as f32;
    let strength = args.opt_f64("strength", 0.01, 1.0)?.unwrap_or(0.5) as f32;
    let density = args.opt_f64("density", 0.01, 1.0)?.unwrap_or(0.5) as f32;
    let speed = args.opt_f64("speed", 0.01, 1.0)?.unwrap_or(0.5) as f32;
    let pressure = args.opt_f64("pressure", 0.0, 1.0)?.unwrap_or(1.0) as f32;
    let elapsed_ms = args.opt_f64("elapsed_ms", 0.0, 250.0)?.unwrap_or(16.0) as f32;

    let mut from = InputPoint::new(cx, cy, pressure);
    let mut to = InputPoint::new(cx + dx, cy + dy, pressure);
    from.timestamp_ns = 0;
    to.timestamp_ns = (elapsed_ms as f64 * 1_000_000.0) as u64;

    let entry = ctx.doc_mut(&document_id)?;
    let layer = entry.activate_layer(layer_id)?;
    entry.doc.begin_liquify()?;
    let changed = match entry.doc.liquify_dab(LiquifyDab {
        tool,
        radius,
        strength,
        density,
        speed,
        pressure_enabled: pressure < 1.0,
        from,
        to,
        elapsed_ms,
    }) {
        Ok(changed) => changed,
        Err(error) => {
            let _ = entry.doc.cancel_liquify();
            return Err(error.into());
        }
    };
    let committed = match entry.doc.commit_liquify() {
        Ok(changed) => changed,
        Err(error) => {
            let _ = entry.doc.cancel_liquify();
            return Err(error.into());
        }
    };

    let tool_name = ["push", "bloat", "twirl", "reconstruct"][tool as usize];
    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "layer_id": layer,
        "tool": tool_name,
        "changed": changed,
        "committed": committed,
        "radius": radius,
        "revision": entry.doc.revision(),
    }))
}

fn lerp(a: [f64; 2], b: [f64; 2], t: f64) -> [f64; 2] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
}
