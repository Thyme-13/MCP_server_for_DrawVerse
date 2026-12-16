//! Layer editing tools: `remove_layer`, `duplicate_layer`, `reorder_layer`,
//! `set_layer` and `merge_down`.
//!
//! Every tool validates the live layer stack before calling the kernel, so a
//! rejected call leaves the document untouched, and every mutation maps to one
//! kernel command, i.e. a single undo step. Layer ids are kernel ids: `0` never
//! names a layer and is rejected as not found.

use crate::error::{ToolError, ToolResult};
use crate::json::Args;
use crate::tools::{document_id_schema, layer_id_schema, layer_summary, Ctx, Tool};
use paint_core::{Document, Layer, LayerId, LayerProperties};
use serde_json::{json, Value};

pub fn remove_tool() -> Tool {
    Tool {
        name: "remove_layer",
        description: "Delete a layer as one undoable command. A raster layer takes its mask with \
                      it; a group is removed with its children unless keep_group_children is true, \
                      in which case the children are re-parented to the group's parent first \
                      (kernel remove_layers).",
        input_schema: remove_schema,
        handler: remove,
    }
}

pub fn duplicate_tool() -> Tool {
    Tool {
        name: "duplicate_layer",
        description: "Duplicate a layer (pixels, mask and group children included) directly above \
                      the source and make the copy active. Returns the new layer id and its \
                      kernel-assigned name.",
        input_schema: duplicate_schema,
        handler: duplicate,
    }
}

pub fn reorder_tool() -> Tool {
    Tool {
        name: "reorder_layer",
        description: "Move a layer in the stack as one undoable command: above or below another \
                      layer, into a group, or to the top of the root stack. Maps onto the kernel \
                      drop_layers target/placement arguments; active layer and pixels are unchanged.",
        input_schema: reorder_schema,
        handler: reorder,
    }
}

pub fn set_tool() -> Tool {
    Tool {
        name: "set_layer",
        description: "Change a layer's name, visibility and/or opacity (kernel rename_layer and \
                      set_layer_properties). Supply at least one of the three; every supplied \
                      field is one history step (properties first, then the rename).",
        input_schema: set_schema,
        handler: set_layer,
    }
}

pub fn merge_tool() -> Tool {
    Tool {
        name: "merge_down",
        description: "Merge a raster layer into the layer directly below it in the same group, or \
                      flatten a group into a single layer, producing one new layer that keeps the \
                      upper layer's name (kernel merge_layers). One undo step.",
        input_schema: merge_schema,
        handler: merge_down,
    }
}

pub fn add_mask_tool() -> Tool {
    Tool {
        name: "add_mask",
        description: "Create an empty layer mask on a layer (kernel add_mask). The mask starts \
                      empty, i.e. it hides nothing; paint on the mask layer (stroke with \
                      layer_id = mask_layer_id, or without layer_id while it is active) to hide \
                      pixels: dark ink hides, white or unpainted pixels reveal. The new mask \
                      becomes the active layer. One undo step.",
        input_schema: add_mask_schema,
        handler: add_mask,
    }
}

pub fn set_mask_linked_tool() -> Tool {
    Tool {
        name: "set_mask_linked",
        description:
            "Link or unlink a mask to its owning layer (kernel set_mask_linked). A linked \
                      mask follows the layer's position and transform; the mask keeps its own id \
                      in both states.",
        input_schema: set_mask_linked_schema,
        handler: set_mask_linked,
    }
}

// --- schemas ---------------------------------------------------------------

fn remove_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "layer_id": layer_id_schema("Layer (or group) to delete."),
            "keep_group_children": {
                "type": "boolean",
                "default": false,
                "description": "Only for a group: re-parent its children to the group's parent and \
                                delete just the group container. Ignored for raster layers."
            }
        },
        "required": ["document_id", "layer_id"],
        "additionalProperties": false
    })
}

fn duplicate_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "layer_id": layer_id_schema("Layer to duplicate.")
        },
        "required": ["document_id", "layer_id"],
        "additionalProperties": false
    })
}

fn reorder_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "layer_id": layer_id_schema("Layer to move."),
            "position": {
                "type": "string",
                "enum": ["above", "below", "into", "top"],
                "description": "Placement: \"above\" directly on top of target_layer_id, \"below\" \
                                directly under target_layer_id's subtree, \"into\" inside a group \
                                target (target must be a group), \"top\" above every root-level \
                                layer (no target_layer_id allowed)."
            },
            "target_layer_id": {
                "type": "integer",
                "minimum": 1,
                "description": "Reference layer; required for above/below/into, rejected for top."
            }
        },
        "required": ["document_id", "layer_id", "position"],
        "additionalProperties": false
    })
}

fn set_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "layer_id": layer_id_schema("Layer to modify."),
            "name": {
                "type": "string",
                "minLength": 1,
                "maxLength": 1024,
                "description": "New layer name (1..=1024 UTF-8 bytes, must not be blank)."
            },
            "visible": {
                "type": "boolean",
                "description": "Layer visibility (kernel LayerProperties.visible)."
            },
            "opacity": {
                "type": "number",
                "minimum": 0,
                "maximum": 1,
                "description": "Layer opacity (kernel LayerProperties.opacity), 0..=1."
            }
        },
        "required": ["document_id", "layer_id"],
        "additionalProperties": false
    })
}

fn merge_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "layer_id": layer_id_schema("Upper raster layer to merge down, or a group to flatten.")
        },
        "required": ["document_id", "layer_id"],
        "additionalProperties": false
    })
}

fn add_mask_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "layer_id": layer_id_schema("Layer that should own the new mask. It must not be a mask \
                                         and must not have a mask yet.")
        },
        "required": ["document_id", "layer_id"],
        "additionalProperties": false
    })
}

fn set_mask_linked_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "mask_layer_id": {
                "type": "integer",
                "minimum": 1,
                "description": "Mask layer id (returned as mask_layer_id by add_mask / add_layer)."
            },
            "linked": {
                "type": "boolean",
                "description": "true to link the mask to its owning layer, false to unlink it."
            }
        },
        "required": ["document_id", "mask_layer_id", "linked"],
        "additionalProperties": false
    })
}

// --- shared helpers --------------------------------------------------------

fn require_layer<'a>(doc: &'a Document, layer_id: LayerId, field: &str) -> ToolResult<&'a Layer> {
    doc.layer(layer_id).ok_or_else(|| {
        ToolError::not_found(
            field,
            format!("layer {layer_id} does not exist in this document"),
        )
        .with_hint(
            "layer ids come from add_layer / duplicate_layer / document_info; 0 is not a layer",
        )
    })
}

fn history_json(doc: &Document) -> Value {
    let (undo, redo) = doc.history_depth();
    json!({ "undo": undo, "redo": redo, "bytes": doc.history_bytes() })
}

/// Whether `parent` is `root` itself or sits anywhere under it.
fn descends_from(doc: &Document, mut parent: LayerId, root: LayerId) -> bool {
    loop {
        if parent == root {
            return true;
        }
        if parent == 0 {
            return false;
        }
        match doc.layer(parent) {
            Some(layer) => parent = layer.parent_id(),
            None => return false,
        }
    }
}

/// `root` plus every layer whose parent chain reaches it, masks included, in
/// stack order.
fn subtree_ids(doc: &Document, root: LayerId) -> Vec<LayerId> {
    doc.layers()
        .iter()
        .filter(|layer| layer.id() == root || descends_from(doc, layer.parent_id(), root))
        .map(|layer| layer.id())
        .collect()
}

// --- handlers --------------------------------------------------------------

fn remove(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["document_id", "layer_id", "keep_group_children"])?;
    let document_id = args.str("document_id")?.to_owned();
    let layer_id = args.u64("layer_id")?;
    let keep_children = args.opt_bool("keep_group_children", false)?;

    let entry = ctx.doc_mut(&document_id)?;
    let is_group = require_layer(&entry.doc, layer_id, "layer_id")?.is_group();
    let removed_ids: Vec<LayerId> = if keep_children && is_group {
        let mut ids = vec![layer_id];
        if let Some(mask) = entry.doc.mask_for(layer_id) {
            ids.push(mask.id());
        }
        ids
    } else {
        subtree_ids(&entry.doc, layer_id)
    };
    entry.doc.remove_layers(&[layer_id], keep_children)?;

    let remaining = entry.doc.layers().len();
    let mut warnings: Vec<&str> = Vec::new();
    if remaining == 0 {
        warnings.push(
            "the document has no layers left; add_layer is needed before painting or exporting",
        );
    }
    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "layer_id": layer_id,
        "removed_layer_ids": removed_ids,
        "remaining_layers": remaining,
        "active_layer_id": entry.doc.active_layer(),
        "revision": entry.doc.revision(),
        "history": history_json(&entry.doc),
        "warnings": warnings,
    }))
}

fn duplicate(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["document_id", "layer_id"])?;
    let document_id = args.str("document_id")?.to_owned();
    let layer_id = args.u64("layer_id")?;

    let entry = ctx.doc_mut(&document_id)?;
    require_layer(&entry.doc, layer_id, "layer_id")?;
    let new_id = entry.doc.duplicate_layers(&[layer_id])?;
    let layer = entry.doc.layer(new_id).expect("duplicated layer exists");
    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "source_layer_id": layer_id,
        "layer_id": new_id,
        "parent_layer_id": layer.parent_id(),
        "layer": layer_summary(layer),
        "active_layer_id": entry.doc.active_layer(),
        "revision": entry.doc.revision(),
        "history": history_json(&entry.doc),
    }))
}

fn reorder(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["document_id", "layer_id", "position", "target_layer_id"])?;
    let document_id = args.str("document_id")?.to_owned();
    let layer_id = args.u64("layer_id")?;
    let position = args.str("position")?.to_owned();

    let entry = ctx.doc_mut(&document_id)?;
    require_layer(&entry.doc, layer_id, "layer_id")?;

    let (target_id, placement) = match position.as_str() {
        "top" => {
            if args.has("target_layer_id") {
                return Err(ToolError::invalid(
                    "target_layer_id",
                    "position \"top\" does not take a target_layer_id",
                ));
            }
            let top = entry
                .doc
                .layers()
                .iter()
                .rev()
                .find(|layer| !layer.is_mask() && layer.parent_id() == 0)
                .map(|layer| layer.id())
                .ok_or_else(|| {
                    ToolError::invalid(
                        "position",
                        "the document has no top-level layer to move above",
                    )
                })?;
            (top, 1)
        }
        "above" | "below" | "into" => {
            let target = match args.raw("target_layer_id") {
                Some(_) => args.u64("target_layer_id")?,
                None => {
                    return Err(ToolError::invalid(
                        "target_layer_id",
                        format!("position {position:?} requires target_layer_id"),
                    ))
                }
            };
            let target_layer = require_layer(&entry.doc, target, "target_layer_id")?;
            if target_layer.is_mask() {
                return Err(ToolError::invalid(
                    "target_layer_id",
                    "a mask belongs to its owner layer and cannot be a drop target",
                ));
            }
            match position.as_str() {
                "above" => (target, 1),
                "below" => (target, 2),
                _ => {
                    if !target_layer.is_group() {
                        return Err(ToolError::invalid(
                            "target_layer_id",
                            "position \"into\" requires a group target layer",
                        ));
                    }
                    if target == layer_id {
                        return Err(ToolError::invalid(
                            "target_layer_id",
                            "cannot move a layer into itself",
                        ));
                    }
                    (target, 0)
                }
            }
        }
        other => {
            return Err(ToolError::invalid(
                "position",
                format!("unknown position {other:?}; use above, below, into or top"),
            ))
        }
    };

    entry.doc.drop_layers(&[layer_id], target_id, placement)?;
    let layer = entry.doc.layer(layer_id).expect("moved layer exists");
    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "layer_id": layer_id,
        "position": position,
        "target_layer_id": target_id,
        "parent_layer_id": layer.parent_id(),
        "layer": layer_summary(layer),
        "active_layer_id": entry.doc.active_layer(),
        "revision": entry.doc.revision(),
        "history": history_json(&entry.doc),
    }))
}

fn set_layer(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["document_id", "layer_id", "name", "visible", "opacity"])?;
    let document_id = args.str("document_id")?.to_owned();
    let layer_id = args.u64("layer_id")?;
    let name = args.opt_str("name")?.map(str::to_owned);
    let visible = if args.has("visible") {
        Some(args.bool("visible")?)
    } else {
        None
    };
    let opacity = args.opt_f64("opacity", 0.0, 1.0)?;

    if name.is_none() && visible.is_none() && opacity.is_none() {
        return Err(ToolError::invalid(
            "arguments",
            "provide at least one of name, visible, opacity",
        ));
    }
    if let Some(name) = &name {
        if name.trim().is_empty() {
            return Err(ToolError::invalid("name", "layer name must not be blank"));
        }
        if name.len() > 1024 {
            return Err(ToolError::invalid(
                "name",
                format!("layer name is {} bytes; the limit is 1024", name.len()),
            ));
        }
        if name.contains('\0') {
            return Err(ToolError::invalid(
                "name",
                "layer name must not contain NUL",
            ));
        }
    }

    let entry = ctx.doc_mut(&document_id)?;
    require_layer(&entry.doc, layer_id, "layer_id")?;
    // Properties first: set_layer_properties is the step that can fail (a fully
    // locked layer returns LAYER_LOCKED), while rename_layer accepts any name
    // that passed the checks above. This order cannot leave a half-applied call.
    if visible.is_some() || opacity.is_some() {
        let before = entry.doc.layer(layer_id).expect("checked").properties();
        let after = LayerProperties {
            visible: visible.unwrap_or(before.visible),
            opacity: opacity.map_or(before.opacity, |value| value as f32),
        };
        entry.doc.set_layer_properties(layer_id, after)?;
    }
    if let Some(name) = name {
        entry.doc.rename_layer(layer_id, name)?;
    }

    let layer = entry.doc.layer(layer_id).expect("edited layer exists");
    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "layer_id": layer_id,
        "layer": layer_summary(layer),
        "active_layer_id": entry.doc.active_layer(),
        "revision": entry.doc.revision(),
        "history": history_json(&entry.doc),
    }))
}

fn merge_down(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["document_id", "layer_id"])?;
    let document_id = args.str("document_id")?.to_owned();
    let layer_id = args.u64("layer_id")?;

    let entry = ctx.doc_mut(&document_id)?;
    let layer = require_layer(&entry.doc, layer_id, "layer_id")?;
    if layer.is_mask() {
        return Err(ToolError::invalid(
            "layer_id",
            "cannot merge a mask; target its owning layer",
        ));
    }
    if !layer.is_group() {
        let parent = layer.parent_id();
        let position = entry
            .doc
            .layers()
            .iter()
            .position(|candidate| candidate.id() == layer_id)
            .expect("layer is in the stack");
        let has_lower = entry.doc.layers()[..position]
            .iter()
            .rev()
            .any(|candidate| !candidate.is_mask() && candidate.parent_id() == parent);
        if !has_lower {
            return Err(ToolError::invalid(
                "layer_id",
                format!("layer {layer_id} has no layer below it in the same group to merge into"),
            )
            .with_hint("move the layer above a sibling first, or merge a different layer"));
        }
    }

    let new_id = entry.doc.merge_layers(&[layer_id])?;
    let merged = entry.doc.layer(new_id).expect("merged layer exists");
    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "source_layer_id": layer_id,
        "layer_id": new_id,
        "parent_layer_id": merged.parent_id(),
        "layer": layer_summary(merged),
        "active_layer_id": entry.doc.active_layer(),
        "revision": entry.doc.revision(),
        "history": history_json(&entry.doc),
    }))
}

fn add_mask(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["document_id", "layer_id"])?;
    let document_id = args.str("document_id")?.to_owned();
    let layer_id = args.u64("layer_id")?;

    let entry = ctx.doc_mut(&document_id)?;
    let owner = require_layer(&entry.doc, layer_id, "layer_id")?;
    if owner.is_mask() {
        return Err(ToolError::invalid(
            "layer_id",
            "a mask cannot own another mask; pass the owning layer id",
        ));
    }
    if let Some(existing) = entry.doc.mask_for(layer_id) {
        let mask_layer_id = existing.id();
        return Err(ToolError::invalid(
            "layer_id",
            format!("layer {layer_id} already has mask layer {mask_layer_id}"),
        )
        .with_details(json!({ "mask_layer_id": mask_layer_id })));
    }

    let mask_id = entry.doc.add_mask(layer_id)?;
    let mask = entry.doc.layer(mask_id).expect("mask just added");
    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "layer_id": layer_id,
        "mask_layer_id": mask_id,
        "mask": layer_summary(mask),
        "active_layer_id": entry.doc.active_layer(),
        "warnings": ["the new mask is now the active layer: a stroke without layer_id paints the \
                      mask, pass layer_id to paint a pixel layer again"],
        "revision": entry.doc.revision(),
        "history": history_json(&entry.doc),
    }))
}

fn set_mask_linked(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["document_id", "mask_layer_id", "linked"])?;
    let document_id = args.str("document_id")?.to_owned();
    let mask_layer_id = args.u64("mask_layer_id")?;
    let linked = args.bool("linked")?;

    let entry = ctx.doc_mut(&document_id)?;
    let mask = require_layer(&entry.doc, mask_layer_id, "mask_layer_id")?;
    if !mask.is_mask() {
        return Err(ToolError::invalid(
            "mask_layer_id",
            format!(
                "layer {mask_layer_id} is not a mask; pass the mask layer id (add_mask / add_layer \
                 return it as mask_layer_id)"
            ),
        ));
    }
    let before = mask.mask_linked();
    entry.doc.set_mask_linked(mask_layer_id, linked)?;
    let updated = entry.doc.layer(mask_layer_id).expect("mask still exists");
    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "mask_layer_id": mask_layer_id,
        "layer_id": updated.parent_id(),
        "linked": updated.mask_linked(),
        "changed": before != updated.mask_linked(),
        "mask": layer_summary(updated),
        "revision": entry.doc.revision(),
        "history": history_json(&entry.doc),
    }))
}
