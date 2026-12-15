//! `create_document` — allocate an empty headless document.

use crate::color::Color;
use crate::error::ToolResult;
use crate::json::Args;
use crate::tools::{check_canvas, Ctx, Tool};
use serde_json::{json, Value};

pub fn tool() -> Tool {
    Tool {
        name: "create_document",
        description: "Create a new in-memory painting document. The document is never persisted \
                      implicitly: only `export` writes to disk. White backgrounds are constant-time; \
                      other colours are painted with a bucket command on the base layer.",
        input_schema: schema,
        handler: run,
    }
}

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "width": { "type": "integer", "minimum": 1, "maximum": 16384 },
            "height": { "type": "integer", "minimum": 1, "maximum": 16384 },
            "background": {
                "type": ["string", "array"],
                "default": "#FFFFFFFF",
                "description": "sRGB background: \"#RRGGBB\", \"#RRGGBBAA\" or [r,g,b(,a)] in 0..=1. \
                                Solid colours other than opaque white are limited to 4096x4096 pixels \
                                by the kernel's bucket scan budget."
            },
            "resolution": {
                "oneOf": [
                    { "type": "integer", "minimum": 1, "maximum": 9600 },
                    {
                        "type": "object",
                        "properties": {
                            "x": { "type": "integer", "minimum": 1, "maximum": 9600 },
                            "y": { "type": "integer", "minimum": 1, "maximum": 9600 }
                        },
                        "required": ["x", "y"],
                        "additionalProperties": false
                    }
                ],
                "default": 72,
                "description": "Pixel density recorded as bridge metadata. The kernel stores no DPI and \
                                no exporter writes it, so this value never changes pixels."
            },
            "max_history_commands": {
                "type": "integer",
                "minimum": 1,
                "maximum": super::MAX_HISTORY_COMMANDS,
                "description": "Undo-command ceiling for this document (kernel \
                                DocumentOptions.max_history_commands, default 100). Overrides \
                                --max-history-commands; the separate 64 MiB byte budget still trims \
                                oldest entries. document_info reports the effective limit."
            }
        },
        "required": ["width", "height"],
        "additionalProperties": false
    })
}

fn run(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&[
        "width",
        "height",
        "background",
        "resolution",
        "max_history_commands",
    ])?;
    let width = args.u32("width", 1, super::MAX_EDGE)?;
    let height = args.u32("height", 1, super::MAX_EDGE)?;
    check_canvas(width, height, "")?;
    let max_history_commands = if args.has("max_history_commands") {
        Some(args.u32("max_history_commands", 1, super::MAX_HISTORY_COMMANDS)?)
    } else {
        None
    };

    let background = match args.raw("background") {
        Some(value) => Color::parse(value, "background")?,
        None => Color::white(),
    };

    let (resolution_x, resolution_y) = match args.raw("resolution") {
        None => (72, 72),
        Some(Value::Number(_)) => {
            let dpi = args.u32("resolution", 1, 9600)?;
            (dpi, dpi)
        }
        Some(value) => {
            let nested = Args::new(Some(value))?;
            nested.deny_unknown(&["x", "y"])?;
            (nested.u32("x", 1, 9600)?, nested.u32("y", 1, 9600)?)
        }
    };

    let id = ctx.docs.create(
        width,
        height,
        background,
        resolution_x,
        resolution_y,
        max_history_commands,
    )?;
    let entry = ctx.docs.get(&id)?;

    Ok(json!({
        "ok": true,
        "document_id": id,
        "width": width,
        "height": height,
        "background": entry.background,
        "resolution": { "x": resolution_x, "y": resolution_y, "unit": "dpi", "persisted": false },
        "pixel_format": "linear premultiplied RGBA32F",
        "active_layer_id": entry.doc.active_layer(),
        "max_history_commands": entry.doc.document_options().max_history_commands,
        "compute_backend": entry.doc.compute_backend_name(),
        "warnings": entry.warnings,
    }))
}
