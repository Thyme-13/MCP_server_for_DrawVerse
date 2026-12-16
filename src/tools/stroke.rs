//! `stroke` — programmatic pressure-aware stroke from a coordinate sequence.
//!
//! This is the load-bearing feasibility result: the kernel accepts a *sequence*
//! of `InputPoint`s through `begin_brush_stroke` / `stroke_to` / `end_stroke`
//! and needs no live device. Timestamps are synthesised (8 ms per sample,
//! monotonic) because speed dynamics and airbrush intervals read them; the
//! document coordinate space is device-independent.

use crate::color::Color;
use crate::error::{ToolError, ToolResult};
use crate::json::Args;
use crate::tools::{document_id_schema, layer_id_schema, Ctx, Tool};
use paint_core::{BrushMode, InputPoint, Tool as InputTool};
use serde_json::{json, Value};

/// Deterministic sample interval used for synthetic timestamps.
const SAMPLE_INTERVAL_NS: u64 = 8_000_000;
/// Report progress (and poll cancellation) every this many samples.
const PROGRESS_EVERY: u64 = 64;
/// Kernel `paint_core::MAX_BRUSH_RADIUS` is 1000, so the diameter ceiling is 2000.
const MIN_BRUSH_SIZE: f64 = 1.0;
const MAX_BRUSH_SIZE: f64 = 2000.0;
/// User-facing spacing is a fraction of the diameter; the kernel's `Brush.spacing`
/// is a fraction of the radius (0.02..=1.0), i.e. twice this value.
const MIN_BRUSH_SPACING: f64 = 0.01;
const MAX_BRUSH_SPACING: f64 = 0.5;

pub fn tool() -> Tool {
    Tool {
        name: "stroke",
        description: "Paint or erase with a loaded brush along a sequence of pressure points, in one \
                      undoable command. Points are document pixels; pressure/tilt/rotation feed the \
                      brush dynamics exactly as a tablet would. Optional `size` (tip diameter in \
                      pixels) and `spacing` (fraction of diameter) override the loaded brush for \
                      this call only. When `layer_id` names a mask layer (or the active layer is a \
                      mask) the stroke paints the mask, where dark ink hides and white or unpainted \
                      areas reveal. The stroke is rejected atomically: a failure leaves the layer \
                      untouched.",
        input_schema: schema,
        handler: run,
    }
}

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "brush_id": { "type": "string", "minLength": 1, "description": "Handle from load_brush." },
            "layer_id": layer_id_schema(
                "Target pixel layer or mask layer (a mask_layer_id paints the mask). Defaults to \
                 the active layer.",
            ),
            "points": {
                "type": "array",
                "minItems": 1,
                "maxItems": 100000,
                "items": {
                    "type": "object",
                    "properties": {
                        "x": { "type": "number", "minimum": -2000000, "maximum": 2000000 },
                        "y": { "type": "number", "minimum": -2000000, "maximum": 2000000 },
                        "pressure": { "type": "number", "minimum": 0, "maximum": 1, "default": 1 },
                        "tilt_x": { "type": "number", "minimum": -90, "maximum": 90 },
                        "tilt_y": { "type": "number", "minimum": -90, "maximum": 90 },
                        "rotation": { "type": "number", "minimum": -360, "maximum": 360 },
                        "tangential_pressure": { "type": "number", "minimum": -1, "maximum": 1 }
                    },
                    "required": ["x", "y"],
                    "additionalProperties": false
                }
            },
            "opacity": {
                "type": "number",
                "minimum": 0,
                "maximum": 1,
                "description": "Per-dab opacity override. Defaults to the brush's own opacity."
            },
            "size": {
                "type": "number",
                "minimum": MIN_BRUSH_SIZE,
                "maximum": MAX_BRUSH_SIZE,
                "description": "Brush tip diameter in document pixels for this stroke only, overriding \
                                the loaded brush's diameter (kernel Brush.radius = size / 2, radius \
                                0.5..=1000). The loaded brush handle keeps its own size."
            },
            "spacing": {
                "type": "number",
                "minimum": MIN_BRUSH_SPACING,
                "maximum": MAX_BRUSH_SPACING,
                "description": "Distance between dab centres as a fraction of the tip diameter for \
                                this stroke only (0.01..=0.5). The kernel stores spacing relative to \
                                the radius, so the bridge passes spacing * 2 (0.02..=1.0)."
            },
            "flow": {
                "type": "number",
                "minimum": 0,
                "maximum": 1,
                "default": 1,
                "description": "Deposition rate. The kernel exposes ONE per-dab alpha channel, so flow \
                                is folded into it (kernel_opacity = opacity * flow) and echoed back in \
                                `warnings`. There is no independent flow accumulator."
            },
            "color": color_schema_ref(),
            "mode": {
                "type": "string",
                "enum": ["paint", "erase"],
                "default": "paint"
            }
        },
        "required": ["document_id", "brush_id", "points"],
        "additionalProperties": false
    })
}

fn color_schema_ref() -> Value {
    super::color_schema()
}

fn run(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&[
        "document_id",
        "brush_id",
        "layer_id",
        "points",
        "opacity",
        "size",
        "spacing",
        "flow",
        "color",
        "mode",
    ])?;
    let document_id = args.str("document_id")?.to_owned();
    let brush_id = args.str("brush_id")?.to_owned();
    let layer_id = if args.has("layer_id") {
        Some(args.u64("layer_id")?)
    } else {
        None
    };
    let points_value = args.array("points")?;
    if points_value.is_empty() {
        return Err(ToolError::invalid(
            "points",
            "a stroke needs at least one point (the first sample seeds the stroke)",
        ));
    }
    if points_value.len() > ctx.limits.max_points {
        return Err(ToolError::new(
            crate::error::RESOURCE_LIMIT,
            format!(
                "stroke carries {} points; this server allows at most {}",
                points_value.len(),
                ctx.limits.max_points
            ),
        )
        .with_hint("split the stroke into sequential calls"));
    }
    let flow = args.opt_f64("flow", 0.0, 1.0)?.unwrap_or(1.0) as f32;
    let opacity = args.opt_f64("opacity", 0.0, 1.0)?.map(|v| v as f32);
    let size = args.opt_f64("size", MIN_BRUSH_SIZE, MAX_BRUSH_SIZE)?;
    let spacing = args.opt_f64("spacing", MIN_BRUSH_SPACING, MAX_BRUSH_SPACING)?;
    let color = match args.raw("color") {
        Some(value) => Some(Color::parse(value, "color")?.pixel()?),
        None => None,
    };
    let erase = match args.opt_str("mode")?.unwrap_or("paint") {
        "paint" => false,
        "erase" => true,
        other => {
            return Err(ToolError::invalid(
                "mode",
                format!("unknown stroke mode {other:?}; use \"paint\" or \"erase\""),
            ))
        }
    };

    // Copy the definition first: the brush library and the document registry
    // are separate maps and must not be borrowed at the same time.
    let mut definition = ctx.brushes.get(&brush_id)?.definition.clone();
    let brush_default_opacity = definition.brush.opacity;
    let mut warnings: Vec<String> = Vec::new();
    if (flow - 1.0).abs() > f32::EPSILON {
        warnings.push(
            "flow is folded into the kernel's single per-dab opacity channel; there is no separate \
             flow/accumulation parameter"
                .to_owned(),
        );
    }
    definition.brush.opacity = (opacity.unwrap_or(brush_default_opacity) * flow).clamp(0.0, 1.0);
    if let Some(size) = size {
        // The kernel documents the brush definition as caller-owned for colour,
        // mode and temporary size; validate against its radius range (0.5..=1000).
        definition.brush.radius = ((size / 2.0) as f32).clamp(0.5, 1000.0);
    }
    if let Some(spacing) = spacing {
        // Rounding 0.01 * 2 in f32 can land just below the kernel's 0.02 floor;
        // clamping keeps the value inside `Brush::validate`'s accepted range.
        definition.brush.spacing = ((spacing as f32) * 2.0).clamp(0.02, 1.0);
    }
    if let Some(color) = color {
        definition.brush.color = color;
    }
    if erase {
        definition.brush.mode = BrushMode::Erase;
    }
    let effective = (
        super::round4(definition.brush.radius * 2.0),
        super::round4(definition.brush.spacing / 2.0),
    );

    let samples = build_points(points_value, erase)?;
    let total = samples.len() as u64;
    // Copy the per-call handles out before the document borrow: a cancellation
    // must be observable inside the sample loop, not only between tool calls.
    let cancel = ctx.cancel;
    let progress = ctx.progress;
    ctx.checkpoint("stroke was cancelled before the first sample")?;
    let entry = ctx.doc_mut(&document_id)?;
    entry.activate_layer(layer_id)?;

    let wet = definition.wet.enabled();
    let dual_wet = wet && definition.dual.enabled() && definition.dual.color().enabled();

    let mut iter = samples.into_iter();
    let first = iter.next().expect("at least one point");
    if dual_wet {
        entry
            .doc
            .begin_configured_dual_wet_brush_stroke(definition, first, None)?;
    } else if wet {
        entry
            .doc
            .begin_configured_wet_brush_stroke(definition, first, None)?;
    } else {
        entry.doc.begin_brush_stroke(definition, first)?;
    }

    let mut drawn = 0u64;
    for sample in iter {
        if cancel.is_cancelled() {
            // The kernel restores every tile the stroke touched, so a cancelled
            // stroke leaves the layer byte-identical.
            let _ = entry.doc.cancel_stroke();
            return Err(ToolError::cancelled(
                "stroke was cancelled; the kernel rolled back the partial command",
            ));
        }
        if let Err(error) = entry.doc.stroke_to(sample) {
            let _ = entry.doc.cancel_stroke();
            return Err(error.into());
        }
        drawn += 1;
        if drawn.is_multiple_of(PROGRESS_EVERY) {
            progress.report(drawn, Some(total), "stroke samples");
        }
    }

    let changed = if wet {
        entry.doc.end_wet_ink_stroke()?.0
    } else {
        entry.doc.end_stroke()?
    };
    progress.report(total, Some(total), "stroke committed");

    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "layer_id": entry.doc.active_layer(),
        "points": points_value.len(),
        "mode": if erase { "erase" } else { "paint" },
        "brush": { "diameter_px": effective.0, "spacing": effective.1 },
        "changed": changed,
        "revision": entry.doc.revision(),
        "history": { "undo": entry.doc.history_depth().0, "redo": entry.doc.history_depth().1 },
        "warnings": warnings,
    }))
}

fn build_points(values: &[Value], erase: bool) -> ToolResult<Vec<InputPoint>> {
    let tool = if erase {
        InputTool::Eraser
    } else {
        InputTool::Pen
    };
    let mut out = Vec::with_capacity(values.len());
    for (index, value) in values.iter().enumerate() {
        let field = format!("points[{index}]");
        let _ = &field;
        let args = Args::new(Some(value))?;
        args.deny_unknown(&[
            "x",
            "y",
            "pressure",
            "tilt_x",
            "tilt_y",
            "rotation",
            "tangential_pressure",
        ])?;
        let x = args.f64("x", -2_000_000.0, 2_000_000.0)?;
        let y = args.f64("y", -2_000_000.0, 2_000_000.0)?;
        let pressure = args.opt_f64("pressure", 0.0, 1.0)?.unwrap_or(1.0) as f32;
        let tilt_x = args.opt_f64("tilt_x", -90.0, 90.0)?.unwrap_or(0.0) as f32;
        let tilt_y = args.opt_f64("tilt_y", -90.0, 90.0)?.unwrap_or(0.0) as f32;
        let rotation = args.opt_f64("rotation", -360.0, 360.0)?.unwrap_or(0.0) as f32;
        let tangential = args
            .opt_f64("tangential_pressure", -1.0, 1.0)?
            .unwrap_or(0.0) as f32;

        let mut capabilities = 0u32;
        if tilt_x != 0.0 || tilt_y != 0.0 {
            capabilities |= 2;
        }
        if rotation != 0.0 {
            capabilities |= 4;
        }

        out.push(InputPoint {
            x,
            y,
            pressure,
            tilt_x,
            tilt_y,
            rotation,
            tangential_pressure: tangential,
            buttons: 1,
            capabilities,
            tool,
            timestamp_ns: index as u64 * SAMPLE_INTERVAL_NS,
        });
    }
    Ok(out)
}
