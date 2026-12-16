//! `preview` / `layer_preview` — display proxies so an agent can look without
//! exporting.
//!
//! Both use `paint_render::render_sampled_preview` (the kernel's display-only
//! point sampler, `core/crates/paint-render/src/interactive.rs:53`) on a
//! `DocumentSnapshot`: a snapshot shares tiles and never mutates the document or
//! its history. The result is encoded to PNG and returned as an MCP `image`
//! content block, so the client can look at the result of its own commands.
//!
//! `preview` renders the whole document. `layer_preview` asks the kernel for
//! `Document::layer_preview(id)` first: raw layer content at normal blend, full
//! fill and no clipping; a mask becomes an opaque greyscale thumbnail; a group
//! still composes its descendants.
//!
//! Preview pixels are a proxy: never use them as an export. `export` remains the
//! only durable, full-resolution write.

use crate::call::ProgressSink;
use crate::error::{ToolError, ToolResult};
use crate::json::Args;
use crate::tools::{document_id_schema, layer_id_schema, Ctx, Tool};
use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};
use paint_core::DocumentSnapshot;
use paint_render::{
    render_sampled_preview, FramePixels, PixelFormat, Region, RenderError, RenderRequest,
};
use paint_task::CancellationToken;
use serde_json::{json, Value};

/// Default long edge of the proxy.
const DEFAULT_EDGE: u32 = 512;
/// Keep well inside `paint_render::MAX_OUTPUT_EDGE` / `MAX_OUTPUT_PIXELS`.
const MAX_EDGE: u32 = 2048;

pub fn tool() -> Tool {
    Tool {
        name: "preview",
        description: "Render a scaled-down PNG of the whole document and return it as an image \
                      content block, so you can see the canvas without exporting to disk. \
                      Display proxy only (point-sampled, never upscaled); it reads a snapshot and \
                      changes nothing. Use export for the full-resolution file.",
        input_schema: schema,
        handler: run,
    }
}

pub fn layer_tool() -> Tool {
    Tool {
        name: "layer_preview",
        description: "Render one layer alone as an image content block: raw content at normal \
                      blend, full fill and no clipping (kernel layer_preview). A mask renders as an \
                      opaque greyscale thumbnail (dark = hidden); a group composes its \
                      descendants. Display proxy only (point-sampled, never upscaled); reads a \
                      snapshot and changes nothing.",
        input_schema: layer_schema,
        handler: layer_run,
    }
}

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "max_width": {
                "type": "integer",
                "minimum": 8,
                "maximum": MAX_EDGE,
                "default": DEFAULT_EDGE,
                "description": "Upper bound for the proxy width; the document is never enlarged."
            },
            "max_height": {
                "type": "integer",
                "minimum": 8,
                "maximum": MAX_EDGE,
                "default": DEFAULT_EDGE,
                "description": "Upper bound for the proxy height; the document is never enlarged."
            }
        },
        "required": ["document_id"],
        "additionalProperties": false
    })
}

fn layer_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "layer_id": layer_id_schema("Layer, mask or group to render on its own."),
            "max_width": {
                "type": "integer",
                "minimum": 8,
                "maximum": MAX_EDGE,
                "default": DEFAULT_EDGE,
                "description": "Upper bound for the proxy width; the document is never enlarged."
            },
            "max_height": {
                "type": "integer",
                "minimum": 8,
                "maximum": MAX_EDGE,
                "default": DEFAULT_EDGE,
                "description": "Upper bound for the proxy height; the document is never enlarged."
            }
        },
        "required": ["document_id", "layer_id"],
        "additionalProperties": false
    })
}

/// One rendered proxy, shared by both tools.
struct Rendered {
    out_width: u32,
    out_height: u32,
    scale: f64,
    lod: u32,
    revision: u64,
    png: Vec<u8>,
    visible: u64,
}

fn run(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["document_id", "max_width", "max_height"])?;
    let document_id = args.str("document_id")?.to_owned();
    let max_width = args.opt_u32("max_width", 8, MAX_EDGE, DEFAULT_EDGE)?;
    let max_height = args.opt_u32("max_height", 8, MAX_EDGE, DEFAULT_EDGE)?;

    let entry = ctx.doc(&document_id)?;
    let (width, height) = entry.doc.dimensions();
    ctx.checkpoint("preview was cancelled before rendering")?;
    let snapshot = entry.doc.snapshot();
    let rendered = render_snapshot(
        &snapshot,
        width,
        height,
        max_width,
        max_height,
        ctx.cancel,
        ctx.progress,
    )?;

    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "width": rendered.out_width,
        "height": rendered.out_height,
        "source_width": width,
        "source_height": height,
        "scale": rendered.scale,
        "lod": rendered.lod,
        "revision": rendered.revision,
        "mime_type": "image/png",
        "bytes": rendered.png.len(),
        "non_transparent_pixels": rendered.visible,
        "image": { "mimeType": "image/png", "data": crate::base64::encode(&rendered.png) },
        "note": "display proxy only: point-sampled and never upscaled; export for full resolution",
    }))
}

fn layer_run(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["document_id", "layer_id", "max_width", "max_height"])?;
    let document_id = args.str("document_id")?.to_owned();
    let layer_id = args.u64("layer_id")?;
    let max_width = args.opt_u32("max_width", 8, MAX_EDGE, DEFAULT_EDGE)?;
    let max_height = args.opt_u32("max_height", 8, MAX_EDGE, DEFAULT_EDGE)?;

    let entry = ctx.doc(&document_id)?;
    let (width, height) = entry.doc.dimensions();
    let layer = entry.doc.layer(layer_id).ok_or_else(|| {
        ToolError::not_found(
            "layer_id",
            format!("layer {layer_id} does not exist in document {document_id}"),
        )
        .with_hint("layer ids come from add_layer / document_info")
    })?;
    let layer_name = layer.name().to_owned();
    let kind = if layer.is_mask() {
        "mask"
    } else if layer.is_group() {
        "group"
    } else if layer.is_image() {
        "image"
    } else {
        "raster"
    };

    ctx.checkpoint("layer preview was cancelled before rendering")?;
    let snapshot = entry.doc.layer_preview(layer_id)?;
    let rendered = render_snapshot(
        &snapshot,
        width,
        height,
        max_width,
        max_height,
        ctx.cancel,
        ctx.progress,
    )?;

    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "layer_id": layer_id,
        "layer_name": layer_name,
        "layer_kind": kind,
        "width": rendered.out_width,
        "height": rendered.out_height,
        "source_width": width,
        "source_height": height,
        "scale": rendered.scale,
        "lod": rendered.lod,
        "revision": rendered.revision,
        "mime_type": "image/png",
        "bytes": rendered.png.len(),
        "non_transparent_pixels": rendered.visible,
        "image": { "mimeType": "image/png", "data": crate::base64::encode(&rendered.png) },
        "note": "raw layer content at normal blend and full fill; display proxy only",
    }))
}

/// Shared render path: size the proxy (never enlarging), point-sample the
/// snapshot, straighten the premultiplied alpha and encode PNG.
fn render_snapshot(
    snapshot: &DocumentSnapshot,
    source_width: u32,
    source_height: u32,
    max_width: u32,
    max_height: u32,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> ToolResult<Rendered> {
    let scale = f64::min(
        f64::min(
            max_width as f64 / f64::from(source_width),
            max_height as f64 / f64::from(source_height),
        ),
        1.0,
    );
    let out_width = ((f64::from(source_width) * scale).round() as u32).max(1);
    let out_height = ((f64::from(source_height) * scale).round() as u32).max(1);

    progress.report(0, Some(1), "rendering preview");

    let request = RenderRequest {
        region: Region {
            x: 0.0,
            y: 0.0,
            width: f64::from(source_width),
            height: f64::from(source_height),
        },
        width: out_width,
        height: out_height,
        format: PixelFormat::SrgbRgba8Premultiplied,
    };
    let frame = render_sampled_preview(snapshot, request, cancel).map_err(render_error)?;

    let premultiplied = match frame.pixels {
        FramePixels::Srgb(bytes) => bytes,
        FramePixels::Linear(values) => values
            .iter()
            .flat_map(|p| paint_render::display_pixel(*p))
            .collect(),
    };
    let (straight, visible) = straighten(&premultiplied);
    let png = encode_png(&straight, out_width, out_height)?;

    progress.report(1, Some(1), "preview ready");

    Ok(Rendered {
        out_width,
        out_height,
        scale,
        lod: frame.lod,
        revision: frame.revision,
        png,
        visible,
    })
}

fn render_error(error: RenderError) -> ToolError {
    match error {
        RenderError::Cancelled => ToolError::cancelled("preview was cancelled while rendering"),
        RenderError::InvalidRequest => {
            ToolError::invalid("max_width/max_height", "the proxy size was rejected")
        }
        RenderError::ResourceLimit => ToolError::new(
            crate::error::RESOURCE_LIMIT,
            "the requested proxy exceeds the kernel render budget",
        )
        .with_hint("lower max_width / max_height"),
        RenderError::Storage(message) => {
            ToolError::new(crate::error::IO_ERROR, format!("render failed: {message}"))
        }
    }
}

/// `PixelFormat::SrgbRgba8Premultiplied` is premultiplied for GPU uploads, while
/// PNG consumers expect straight alpha, so divide the colour channels back out.
/// Also counts pixels that are not fully transparent.
fn straighten(premultiplied: &[u8]) -> (Vec<u8>, u64) {
    let mut straight = Vec::with_capacity(premultiplied.len());
    let mut visible = 0u64;
    // `as_chunks` is stable since 1.88, which is the declared MSRV.
    for pixel in premultiplied.as_chunks::<4>().0 {
        let alpha = pixel[3];
        if alpha == 0 {
            straight.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        visible += 1;
        let channel = |value: u8| {
            // Round to nearest so a fully opaque pixel is copied unchanged.
            ((u32::from(value) * 255 + u32::from(alpha) / 2) / u32::from(alpha)).min(255) as u8
        };
        straight.extend_from_slice(&[
            channel(pixel[0]),
            channel(pixel[1]),
            channel(pixel[2]),
            alpha,
        ]);
    }
    (straight, visible)
}

fn encode_png(rgba: &[u8], width: u32, height: u32) -> ToolResult<Vec<u8>> {
    let mut buffer = Vec::new();
    PngEncoder::new(&mut buffer)
        .write_image(rgba, width, height, ExtendedColorType::Rgba8)
        .map_err(|error| ToolError::internal(format!("PNG encoding failed: {error}")))?;
    Ok(buffer)
}
