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
pub mod lifecycle;
pub mod selection;
pub mod stroke;
pub mod transform;

use crate::brushes::BrushLibrary;
use crate::documents::{DocEntry, Documents};
use crate::error::{ToolError, ToolResult};
use crate::json::Args;
use serde_json::{json, Value};
use std::path::PathBuf;

/// Process-wide limits that are not part of any single document.
pub struct Limits {
    /// Optional sandbox: every export path must stay under this directory.
    pub export_root: Option<PathBuf>,
    /// Guard rail for `stroke` input volume.
    pub max_points: usize,
    /// Simultaneously open documents; each one owns tiles, history and scratch.
    pub max_documents: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            export_root: None,
            max_points: 100_000,
            max_documents: crate::documents::DEFAULT_MAX_DOCUMENTS,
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
}

impl Ctx<'_> {
    pub fn doc(&self, id: &str) -> ToolResult<&DocEntry> {
        self.docs.get(id)
    }

    pub fn doc_mut(&mut self, id: &str) -> ToolResult<&mut DocEntry> {
        self.docs.get_mut(id)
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
        brush::tool(),
        stroke::tool(),
        fill::tool(),
        history::undo_tool(),
        history::redo_tool(),
        selection::rectangle_tool(),
        selection::ellipse_tool(),
        selection::lasso_tool(),
        selection::wand_tool(),
        selection::clear_tool(),
        transform::transform_tool(),
        transform::liquify_tool(),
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
