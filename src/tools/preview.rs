//! `preview` — display proxy so an agent can see the canvas without exporting.
//!
//! Uses `paint_render::render_sampled_preview` (the kernel's display-only point
//! sampler, `core/crates/paint-render/src/interactive.rs:53`) on a
//! `DocumentSnapshot`: a snapshot shares tiles and never mutates the document or
//! its history. The result is encoded to PNG and returned as an MCP `image`
//! content block, so the client can look at the result of its own commands.
//!
//! Preview pixels are a proxy: never use them as an export. `export` remains the
//! only durable, full-resolution write.

use crate::error::{ToolError, ToolResult};
use crate::json::Args;
use crate::tools::{document_id_schema, Ctx, Tool};
use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};
use paint_render::{
    render_sampled_preview, FramePixels, PixelFormat, Region, RenderError, RenderRequest,
};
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

fn run(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["document_id", "max_width", "max_height"])?;
    let document_id = args.str("document_id")?.to_owned();
    let max_width = args.opt_u32("max_width", 8, MAX_EDGE, DEFAULT_EDGE)?;
    let max_height = args.opt_u32("max_height", 8, MAX_EDGE, DEFAULT_EDGE)?;

    let entry = ctx.doc(&document_id)?;
    let (width, height) = entry.doc.dimensions();
    let scale = f64::min(
        f64::min(
            max_width as f64 / f64::from(width),
            max_height as f64 / f64::from(height),
        ),
        1.0,
    );
    let out_width = ((f64::from(width) * scale).round() as u32).max(1);
    let out_height = ((f64::from(height) * scale).round() as u32).max(1);

    ctx.checkpoint("preview was cancelled before rendering")?;
    ctx.progress.report(0, Some(1), "rendering preview");

    let request = RenderRequest {
        region: Region {
            x: 0.0,
            y: 0.0,
            width: f64::from(width),
            height: f64::from(height),
        },
        width: out_width,
        height: out_height,
        format: PixelFormat::SrgbRgba8Premultiplied,
    };
    let snapshot = entry.doc.snapshot();
    let frame =
        render_sampled_preview(&snapshot, request, ctx.cancel).map_err(|error| match error {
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
        })?;

    let premultiplied = match frame.pixels {
        FramePixels::Srgb(bytes) => bytes,
        FramePixels::Linear(values) => values
            .iter()
            .flat_map(|p| paint_render::display_pixel(*p))
            .collect(),
    };
    let (straight, visible) = straighten(&premultiplied);
    let png = encode_png(&straight, out_width, out_height)?;

    ctx.progress.report(1, Some(1), "preview ready");

    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "width": out_width,
        "height": out_height,
        "source_width": width,
        "source_height": height,
        "scale": scale,
        "lod": frame.lod,
        "revision": frame.revision,
        "mime_type": "image/png",
        "bytes": png.len(),
        "non_transparent_pixels": visible,
        "image": { "mimeType": "image/png", "data": crate::base64::encode(&png) },
        "note": "display proxy only: point-sampled and never upscaled; export for full resolution",
    }))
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
