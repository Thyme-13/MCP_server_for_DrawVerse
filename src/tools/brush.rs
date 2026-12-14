//! `load_brush` — VBR / ABR file or built-in preset.

use crate::error::{ToolError, ToolResult};
use crate::json::Args;
use crate::tools::{Ctx, Tool};
use serde_json::{json, Value};
use std::path::PathBuf;

pub fn tool() -> Tool {
    Tool {
        name: "load_brush",
        description: "Load a brush and return a handle for `stroke`. Sources: a .vbr DrawVerse brush \
                      package, a .abr Photoshop brush set (first preset only; unsupported fields are \
                      dropped by the kernel importer), or a built-in preset id \
                      (round-pressure, round-fine, round-translucent, round-wide). Brush handles are \
                      process-local and expire on restart.",
        input_schema: schema,
        handler: run,
    }
}

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {
                "type": "string",
                "description": "Path to a .vbr or .abr file (absolute, or relative to the server working directory)."
            },
            "preset": {
                "type": "string",
                "description": "Built-in catalog preset id.",
                "examples": ["round-pressure", "round-fine", "round-translucent", "round-wide"]
            }
        },
        "additionalProperties": false,
        "oneOf": [
            { "required": ["path"] },
            { "required": ["preset"] }
        ]
    })
}

fn run(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["path", "preset"])?;
    let path = args.opt_str("path")?;
    let preset = args.opt_str("preset")?;
    if path.is_some() == preset.is_some() {
        return Err(ToolError::invalid(
            "path",
            "supply exactly one of `path` or `preset`",
        ));
    }

    let brush_id = if let Some(path) = path {
        let resolved = PathBuf::from(path);
        if !resolved.is_file() {
            return Err(ToolError::not_found(
                "path",
                format!("brush file not found: {}", resolved.display()),
            )
            .with_hint("the server resolves relative paths against its own working directory"));
        }
        ctx.checkpoint("brush loading was cancelled")?;
        ctx.brushes.load_file(&resolved, ctx.cancel)?
    } else {
        ctx.brushes.load_preset(preset.expect("checked"))?
    };

    let entry = ctx.brushes.get(&brush_id)?;
    let brush = entry.definition.brush;
    Ok(json!({
        "ok": true,
        "brush_id": brush_id,
        "label": entry.label,
        "source": entry.source,
        "radius": brush.radius,
        "diameter": brush.radius * 2.0,
        "opacity": brush.opacity,
        "spacing": brush.spacing,
        "mode": match brush.mode {
            paint_core::BrushMode::Paint => "paint",
            paint_core::BrushMode::Erase => "erase",
            paint_core::BrushMode::Smudge { .. } => "smudge",
        },
        "features": {
            "tip_mask": entry.definition.mask.is_some(),
            "texture": entry.definition.texture.enabled(),
            "dual_tip": entry.definition.dual.enabled(),
            "smoothing": entry.definition.smoothing.enabled(),
            "wet": entry.definition.wet.enabled(),
            "airbrush": entry.definition.airbrush.enabled(),
            "outline": entry.definition.outline.enabled(),
        },
        "warnings": entry.warnings,
    }))
}
