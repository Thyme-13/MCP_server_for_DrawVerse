//! Tool registry.
//!
//! Each tool owns exactly one `inputSchema` and one handler. The handler is the
//! only place allowed to touch the kernel, and it always validates before it
//! mutates: a rejected call must leave the document byte-identical.

pub mod brush;
pub mod create;
pub mod export;
pub mod fill;
pub mod history;
pub mod info;
pub mod layer;
pub mod layer_ops;
pub mod lifecycle;
pub mod preview;
pub mod selection;
pub mod stroke;
pub mod trace;
pub mod transform;

use crate::brushes::BrushLibrary;
use crate::call::ProgressSink;
use crate::documents::{DocEntry, Documents};
use crate::error::{ToolError, ToolResult};
use crate::json::Args;
use paint_task::CancellationToken;
use serde_json::{json, Value};
use std::path::PathBuf;

/// Upper bound for `max_history_commands`, both the CLI flag and the
/// `create_document` argument. The kernel's 64 MiB byte budget trims history
/// independently, so this only stops absurd values from reaching the kernel.
pub const MAX_HISTORY_COMMANDS: u32 = 1_000_000;

/// Process-wide limits that are not part of any single document.
pub struct Limits {
    /// Optional sandbox: every export path must stay under this directory.
    pub export_root: Option<PathBuf>,
    /// Guard rail for `stroke` input volume.
    pub max_points: usize,
    /// Simultaneously open documents; each one owns tiles, history and scratch.
    pub max_documents: usize,
    /// Default undo-command ceiling for documents created or imported by this
    /// server. `None` keeps the kernel default (`DocumentOptions::default()`
    /// uses 100).
    pub history_commands: Option<u32>,
    /// Scratch namespace for paged tiles and history. Defaults to the system
    /// temporary directory, i.e. outside this crate either way.
    pub scratch_dir: Option<PathBuf>,
    /// Free space the scratch space insists on before handing out a page file.
    pub scratch_min_free_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            export_root: None,
            max_points: 100_000,
            max_documents: crate::documents::DEFAULT_MAX_DOCUMENTS,
            history_commands: None,
            scratch_dir: None,
            scratch_min_free_bytes: crate::bridge::DEFAULT_SCRATCH_MIN_FREE_BYTES,
        }
    }
}

pub type Handler = fn(&mut Ctx<'_>, Args) -> ToolResult<Value>;

pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: fn() -> Value,
    pub handler: Handler,
}

pub struct Ctx<'a> {
    pub docs: &'a mut Documents,
    pub brushes: &'a mut BrushLibrary,
    pub limits: &'a Limits,
    /// Set when the client cancelled this call; long tools poll it at safe
    /// points and roll back rather than committing a partial result.
    pub cancel: &'a CancellationToken,
    /// Progress for long tools; a no-op sink when the client sent no token.
    pub progress: &'a dyn ProgressSink,
}

impl Ctx<'_> {
    pub fn doc(&self, id: &str) -> ToolResult<&DocEntry> {
        self.docs.get(id)
    }

    pub fn doc_mut(&mut self, id: &str) -> ToolResult<&mut DocEntry> {
        self.docs.get_mut(id)
    }

    /// Stop before the next irreversible step when the client cancelled.
    pub fn checkpoint(&self, message: impl Into<String>) -> ToolResult<()> {
        if self.cancel.is_cancelled() {
            return Err(ToolError::cancelled(message));
        }
        Ok(())
    }
}

pub fn tools() -> Vec<Tool> {
    vec![
        create::tool(),
        lifecycle::open_tool(),
        lifecycle::close_tool(),
        info::tool(),
        layer::add_layer_tool(),
        layer::set_blend_tool(),
        layer_ops::remove_tool(),
        layer_ops::duplicate_tool(),
        layer_ops::reorder_tool(),
        layer_ops::set_tool(),
        layer_ops::merge_tool(),
        layer_ops::add_mask_tool(),
        layer_ops::set_mask_linked_tool(),
        brush::tool(),
        stroke::tool(),
        fill::tool(),
        history::undo_tool(),
        history::redo_tool(),
        history::select_tool(),
        selection::rectangle_tool(),
        selection::ellipse_tool(),
        selection::lasso_tool(),
        selection::wand_tool(),
        selection::clear_tool(),
        transform::transform_tool(),
        transform::liquify_tool(),
        preview::tool(),
        preview::layer_tool(),
        trace::analyze_tool(),
        trace::trace_tool(),
        export::tool(),
    ]
}

/// Shared `document_id` property for schemas.
pub fn document_id_schema() -> Value {
    json!({
        "type": "string",
        "minLength": 1,
        "description": "Document handle returned by create_document."
    })
}

/// Shared `layer_id` property.
pub fn layer_id_schema(description: &str) -> Value {
    json!({
        "type": "integer",
        "minimum": 1,
        "description": description
    })
}

pub fn blend_schema() -> Value {
    json!({
        "type": ["integer", "string"],
        "minimum": 0,
        "maximum": 27,
        "description": "Blend mode: stable ABI id 0..26, or a name such as \"multiply\" / \"soft-light\". \
                        ID 27 (PassThrough) is group-only and rejected. IDs are taken verbatim from \
                        contracts/ffi/abi.md."
    })
}

pub fn color_schema() -> Value {
    json!({
        "type": ["string", "array"],
        "description": "sRGB colour: \"#RRGGBB\", \"#RRGGBBAA\", [r,g,b] or [r,g,b,a] with 0..=1 components. \
                        Converted once to the kernel's linear premultiplied space."
    })
}

pub fn point_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "x": { "type": "number" },
            "y": { "type": "number" }
        },
        "required": ["x", "y"],
        "additionalProperties": false
    })
}

pub fn operation_schema() -> Value {
    json!({
        "type": "string",
        "enum": ["replace", "add", "subtract", "intersect", "invert"],
        "default": "replace",
        "description": "How the new geometry combines with the existing selection."
    })
}

pub fn parse_operation(value: Option<&str>) -> ToolResult<paint_core::SelectionOperation> {
    use paint_core::SelectionOperation as Op;
    Ok(
        match value.unwrap_or("replace").to_ascii_lowercase().as_str() {
            "replace" => Op::Replace,
            "add" => Op::Add,
            "subtract" => Op::Subtract,
            "intersect" => Op::Intersect,
            "invert" => Op::Invert,
            other => {
                return Err(ToolError::invalid(
                    "operation",
                    format!("unknown selection operation {other:?}"),
                )
                .with_details(json!({
                    "accepted": ["replace", "add", "subtract", "intersect", "invert"]
                })))
            }
        },
    )
}

/// Document pixel limit shared by creation and export (`paint_io::MAX_EDGE`,
/// `paint_io::MAX_PIXELS`). Documents outside this range could be created but
/// never exported, so they are rejected up front.
pub const MAX_EDGE: u32 = 16_384;
pub const MAX_PIXELS: u64 = 134_217_728;

pub fn check_canvas(width: u32, height: u32, field_prefix: &str) -> ToolResult<()> {
    if width == 0 || height == 0 || width > MAX_EDGE || height > MAX_EDGE {
        return Err(ToolError::invalid(
            format!("{field_prefix}width/height"),
            format!("canvas edges must be 1..={MAX_EDGE}"),
        ));
    }
    let pixels = u64::from(width) * u64::from(height);
    if pixels > MAX_PIXELS {
        return Err(ToolError::invalid(
            format!("{field_prefix}width/height"),
            "canvas exceeds the 134,217,728 pixel export budget",
        )
        .with_details(json!({ "pixels": pixels, "limit": MAX_PIXELS })));
    }
    Ok(())
}

/// JSON-friendly rounding for f32 values echoed back to clients: `0.3f32` as
/// `f64` prints `0.30000001192092896`, four decimals keep replies readable.
pub fn round4(value: f32) -> f64 {
    (f64::from(value) * 10_000.0).round() / 10_000.0
}

/// Canonical layer description shared by `document_info` and every layer-editing
/// tool, so a client can compare replies without field-by-field mapping.
pub fn layer_summary(layer: &paint_core::Layer) -> Value {
    let properties = layer.properties();
    let appearance = layer.appearance();
    json!({
        "layer_id": layer.id(),
        "parent_layer_id": layer.parent_id(),
        "name": layer.name(),
        "visible": properties.visible,
        "opacity": round4(properties.opacity),
        "blend_id": crate::blend::id_of(appearance.blend),
        "blend": crate::blend::name_of(appearance.blend),
        "fill": round4(appearance.fill),
        "clipped": layer.is_clipped(),
        "mask": layer.is_mask(),
        "group": layer.is_group(),
        "mask_linked": layer.mask_linked(),
        "tiles": layer.retained_tile_count(),
        "offset": { "x": appearance.offset_x, "y": appearance.offset_y },
    })
}
