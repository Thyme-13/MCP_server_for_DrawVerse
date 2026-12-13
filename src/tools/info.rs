//! `document_info` — read-only state report.
//!
//! Auxiliary tool (not requested in the contract) so an agent can inspect the
//! result of its own commands without exporting first.

use crate::blend;
use crate::error::ToolResult;
use crate::json::Args;
use crate::tools::{document_id_schema, Ctx, Tool};
use serde_json::{json, Value};

pub fn tool() -> Tool {
    Tool {
        name: "document_info",
        description:
            "Report canvas size, layer stack, selection state and history depth of a live \
                      document. Read-only; never touches pixels.",
        input_schema: schema,
        handler: run,
    }
}

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": { "document_id": document_id_schema() },
        "required": ["document_id"],
        "additionalProperties": false
    })
}

fn run(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["document_id"])?;
    let entry = ctx.doc(args.str("document_id")?)?;
    let (width, height) = entry.doc.dimensions();
    let (undo, redo) = entry.doc.history_depth();

    let layers: Vec<Value> = entry
        .doc
        .layers()
        .iter()
        .map(|layer| {
            let appearance = layer.appearance();
            json!({
                "layer_id": layer.id(),
                "name": layer.name(),
                "blend_id": blend::id_of(appearance.blend),
                "blend": blend::name_of(appearance.blend),
                "fill": appearance.fill,
                "clipped": layer.is_clipped(),
                "mask": layer.is_mask(),
                "group": layer.is_group(),
                "mask_linked": layer.mask_linked(),
                "tiles": layer.retained_tile_count(),
                "offset": { "x": appearance.offset_x, "y": appearance.offset_y },
            })
        })
        .collect();

    Ok(json!({
        "ok": true,
        "document_id": entry.id,
        "width": width,
        "height": height,
        "background": entry.background,
        "resolution": { "x": entry.resolution_x, "y": entry.resolution_y, "persisted": false },
        "active_layer_id": entry.doc.active_layer(),
        "layers": layers,
        "selection_enabled": entry.doc.selection().enabled(),
        "selection_steps": entry.doc.selection().steps().len(),
        "history": { "undo": undo, "redo": redo, "bytes": entry.doc.history_bytes() },
        "tile_count": entry.doc.tile_count(),
        "revision": entry.doc.revision(),
        "compute_backend": entry.doc.compute_backend_name(),
        "kernel_abi": format!("{}.{}", paint_ffi::PAINT_ABI_MAJOR, paint_ffi::PAINT_ABI_MINOR),
        "open_documents": ctx.docs.len(),
        "max_documents": ctx.docs.max_documents(),
        "persisted": false,
    }))
}
