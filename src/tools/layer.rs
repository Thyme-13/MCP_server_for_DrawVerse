//! `add_layer` / `set_blend`.

use crate::blend;
use crate::error::ToolResult;
use crate::json::Args;
use crate::tools::{blend_schema, document_id_schema, layer_id_schema, Ctx, Tool};
use serde_json::{json, Value};

pub fn add_layer_tool() -> Tool {
    Tool {
        name: "add_layer",
        description: "Add a pixel layer above the active layer and optionally apply one of the 27 \
                      layer blend modes, a clipping flag and a layer mask. Blend ids are the stable \
                      ABI ids 0..26 from contracts/ffi/abi.md.",
        input_schema: add_layer_schema,
        handler: add_layer,
    }
}

pub fn set_blend_tool() -> Tool {
    Tool {
        name: "set_blend",
        description: "Change the blend mode of an existing layer. Accepts an ABI id (0..26) or a \
                      mode name. PassThrough (27) is group-only and rejected.",
        input_schema: set_blend_schema,
        handler: set_blend,
    }
}

fn add_layer_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "name": { "type": "string", "minLength": 1, "maxLength": 1024 },
            "blend": blend_schema(),
            "clipped": {
                "type": "boolean",
                "default": false,
                "description": "Clip this layer to the alpha of the layer below (kernel set_layer_clipping)."
            },
            "mask": {
                "type": "boolean",
                "default": false,
                "description": "Create an empty layer mask owned by the new layer."
            },
            "fill": {
                "type": "number",
                "minimum": 0,
                "maximum": 1,
                "default": 1,
                "description": "Layer fill (kernel LayerAppearance.fill)."
            }
        },
        "required": ["document_id"],
        "additionalProperties": false
    })
}

fn set_blend_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "layer_id": layer_id_schema("Target layer id."),
            "blend": blend_schema()
        },
        "required": ["document_id", "layer_id", "blend"],
        "additionalProperties": false
    })
}

fn add_layer(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["document_id", "name", "blend", "clipped", "mask", "fill"])?;
    let document_id = args.str("document_id")?.to_owned();
    let mode = match args.raw("blend") {
        Some(value) => Some(blend::parse(value, "blend")?),
        None => None,
    };
    let clipped = args.opt_bool("clipped", false)?;
    let with_mask = args.opt_bool("mask", false)?;
    let fill = args.opt_f64("fill", 0.0, 1.0)?;

    let entry = ctx.doc_mut(&document_id)?;
    let name = match args.opt_str("name")? {
        Some(name) => name.to_owned(),
        None => format!("Layer {}", entry.doc.layers().len() + 1),
    };
    let layer_id = entry.doc.add_layer(name.clone())?;

    if mode.is_some() || fill.is_some() {
        let mut appearance = entry
            .doc
            .layer(layer_id)
            .expect("layer just added")
            .appearance();
        if let Some(mode) = mode {
            appearance.blend = mode;
        }
        if let Some(fill) = fill {
            appearance.fill = fill as f32;
        }
        entry.doc.set_layer_appearance(layer_id, appearance)?;
    }

    if clipped {
        entry.doc.set_layer_clipping(layer_id, true)?;
    }

    let mask_layer_id = if with_mask {
        Some(entry.doc.add_mask(layer_id)?)
    } else {
        None
    };
    // add_mask makes the mask the active node; painting must target the layer.
    entry.doc.set_active_layer(layer_id)?;

    let stored = entry
        .doc
        .layer(layer_id)
        .expect("layer exists")
        .appearance();
    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "layer_id": layer_id,
        "name": name,
        "mask_layer_id": mask_layer_id,
        "blend_id": blend::id_of(stored.blend),
        "blend": blend::name_of(stored.blend),
        "fill": stored.fill,
        "clipped": clipped,
        "active_layer_id": entry.doc.active_layer(),
        "warnings": if clipped {
            json!(["clipping copies the base alpha of the layer below; it is not a new group"])
        } else {
            json!([])
        },
    }))
}

fn set_blend(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["document_id", "layer_id", "blend"])?;
    let document_id = args.str("document_id")?.to_owned();
    let layer_id = args.u64("layer_id")?;
    let mode = blend::parse(args.require("blend")?, "blend")?;

    let entry = ctx.doc_mut(&document_id)?;
    if entry.doc.layer(layer_id).is_none() {
        return Err(crate::error::ToolError::not_found(
            "layer_id",
            format!("layer {layer_id} does not exist"),
        ));
    }
    if entry
        .doc
        .layer(layer_id)
        .is_some_and(|layer| layer.is_mask())
    {
        return Err(crate::error::ToolError::invalid(
            "layer_id",
            "layer masks have no blend mode; target the owning layer",
        ));
    }
    let mut appearance = entry.doc.layer(layer_id).expect("checked").appearance();
    appearance.blend = mode;
    entry.doc.set_layer_appearance(layer_id, appearance)?;

    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "layer_id": layer_id,
        "blend_id": blend::id_of(mode),
        "blend": blend::name_of(mode),
        "revision": entry.doc.revision(),
    }))
}
