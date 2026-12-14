//! `open_document` / `close_document` — document lifetime.
//!
//! Without these two, an agent session only ever allocates: `create_document`
//! had no counterpart, so tiles, history and scratch space accumulated until the
//! process died. `close_document` is the explicit release, and the registry
//! refuses new documents past `--max-documents` rather than growing silently.

use crate::error::{ToolError, ToolResult};
use crate::json::Args;
use crate::tools::{document_id_schema, Ctx, Tool};
use serde_json::{json, Value};
use std::path::PathBuf;

pub fn open_tool() -> Tool {
    Tool {
        name: "open_document",
        description: "Import an existing png/jpeg/webp/ora file as a live document so further \
                      strokes, selections and exports can build on it. ORA keeps its layer stack; \
                      flat rasters arrive as a single layer. The file is read, never modified.",
        input_schema: open_schema,
        handler: open,
    }
}

pub fn close_tool() -> Tool {
    Tool {
        name: "close_document",
        description: "Release a document and everything it holds (tiles, undo history, scratch \
                      space). Nothing is written to disk by this call: export first if the work \
                      matters. Reusing a closed id fails with NOT_FOUND.",
        input_schema: close_schema,
        handler: close,
    }
}

fn open_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": {
                "type": "string",
                "minLength": 1,
                "description": "Absolute path, or relative to the server working directory. The \
                                container is detected from the file signature, not the extension."
            }
        },
        "required": ["path"],
        "additionalProperties": false
    })
}

fn close_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "document_id": document_id_schema() },
        "required": ["document_id"],
        "additionalProperties": false
    })
}

fn open(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["path"])?;
    let raw = args.str("path")?;
    let path = PathBuf::from(raw);
    if !path.is_file() {
        return Err(ToolError::not_found(
            "path",
            format!("document file not found: {}", path.display()),
        )
        .with_hint("relative paths resolve against the server working directory"));
    }

    ctx.checkpoint("open_document was cancelled")?;
    ctx.progress.report(0, Some(1), "importing document");
    let opened = ctx.docs.open(&path, ctx.cancel)?;
    ctx.progress.report(1, Some(1), "document imported");
    let entry = ctx.docs.get(&opened.id)?;
    Ok(json!({
        "ok": true,
        "document_id": opened.id,
        "path": path.display().to_string(),
        "format": opened.format,
        "width": opened.width,
        "height": opened.height,
        "layers": opened.layers,
        "active_layer_id": entry.doc.active_layer(),
        "resolution": { "x": entry.resolution_x, "y": entry.resolution_y, "persisted": false },
        "open_documents": ctx.docs.len(),
        "max_documents": ctx.docs.max_documents(),
        "warnings": entry.warnings,
    }))
}

fn close(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["document_id"])?;
    let document_id = args.str("document_id")?.to_owned();
    let freed = ctx.docs.close(&document_id)?;
    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "freed": {
            "width": freed.width,
            "height": freed.height,
            "layers": freed.layers,
            "tiles": freed.tiles,
            "history_bytes": freed.history_bytes,
            "undo": freed.undo,
            "redo": freed.redo,
        },
        "open_documents": ctx.docs.len(),
        "max_documents": ctx.docs.max_documents(),
        "note": "close_document does not write to disk; export first if the work must survive",
    }))
}
