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
    proxy_schema(document_id_schema(), None)
}

fn layer_schema() -> Value {
    proxy_schema(
        document_id_schema(),
        Some(layer_id_schema(
            "Layer, mask or group to render on its own.",
        )),
    )
}

/// Shared input schema body for `preview` and `layer_preview`: sizing, crop
/// and the coordinate grid overlay.
fn proxy_schema(document_id: Value, layer_id: Option<Value>) -> Value {
    let mut properties = json!({
        "document_id": document_id,
        "max_width": {
            "type": "integer",
            "minimum": 8,
            "maximum": MAX_EDGE,
            "default": DEFAULT_EDGE,
            "description": "Upper bound for the proxy width; nothing is ever enlarged."
        },
        "max_height": {
            "type": "integer",
            "minimum": 8,
            "maximum": MAX_EDGE,
            "default": DEFAULT_EDGE,
            "description": "Upper bound for the proxy height; nothing is ever enlarged."
        },
        "crop": {
            "type": "object",
            "properties": {
                "x": { "type": "number", "minimum": 0 },
                "y": { "type": "number", "minimum": 0 },
                "width": { "type": "number", "exclusiveMinimum": 0 },
                "height": { "type": "number", "exclusiveMinimum": 0 }
            },
            "required": ["x", "y", "width", "height"],
            "additionalProperties": false,
            "description": "Render only this sub-rectangle of the document (document pixels, must \
                            lie inside the canvas). The proxy is sized to the crop and never \
                            enlarged, so a small crop acts as a native-resolution zoom."
        },
        "grid": {
            "type": "integer",
            "minimum": 1,
            "maximum": 16384,
            "description": "Optional coordinate grid: overlay 1 px magenta lines at multiples of \
                            this step (document pixels) and list those coordinates in the reply's \
                            `grid` field, so positions can be read off the proxy."
        }
    });
    let mut required = vec!["document_id"];
    if let Some(layer) = layer_id {
        properties["layer_id"] = layer;
        required.push("layer_id");
    }
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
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
    /// Document-space coordinates of the grid lines drawn on the proxy.
    grid: Option<(Vec<f64>, Vec<f64>)>,
}

/// Sub-rectangle of the document to render, in document pixels.
#[derive(Clone, Copy)]
struct Crop {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

fn parse_crop(args: &Args, doc_width: u32, doc_height: u32) -> ToolResult<Option<Crop>> {
    let Some(spec) = args.opt_object("crop")? else {
        return Ok(None);
    };
    spec.deny_unknown(&["x", "y", "width", "height"])?;
    let max_w = f64::from(doc_width);
    let max_h = f64::from(doc_height);
    let x = spec.f64("x", 0.0, max_w)?;
    let y = spec.f64("y", 0.0, max_h)?;
    let width = spec.f64("width", 0.0, max_w)?;
    let height = spec.f64("height", 0.0, max_h)?;
    if width <= 0.0 || height <= 0.0 {
        return Err(ToolError::invalid(
            "crop",
            "crop width and height must be positive",
        ));
    }
    if x + width > max_w + 1e-6 || y + height > max_h + 1e-6 {
        return Err(ToolError::invalid(
            "crop",
            format!(
                "crop ({x}, {y}, {width}x{height}) exceeds the {doc_width}x{doc_height} document"
            ),
        ));
    }
    Ok(Some(Crop {
        x,
        y,
        width,
        height,
    }))
}

fn parse_grid(args: &Args) -> ToolResult<Option<u32>> {
    if args.has("grid") {
        Ok(Some(args.u32("grid", 1, crate::tools::MAX_EDGE)?))
    } else {
        Ok(None)
    }
}

/// Multiples of `step` strictly inside `[origin, origin + extent)`.
fn grid_coordinates(step: u32, origin: f64, extent: f64) -> Vec<f64> {
    let mut lines = Vec::new();
    let step = f64::from(step);
    let end = origin + extent;
    let mut value = (origin / step).floor() * step;
    while value <= origin + 1e-9 {
        value += step;
    }
    while value < end - 1e-9 && lines.len() <= 1024 {
        lines.push(value);
        value += step;
    }
    lines
}

fn render_extras(
    payload: &mut Value,
    crop: Option<Crop>,
    grid_step: Option<u32>,
    rendered: &Rendered,
) {
    if let Some(crop) = crop {
        payload["crop"] = json!({
            "x": crop.x,
            "y": crop.y,
            "width": crop.width,
            "height": crop.height,
        });
    }
    if let (Some(step), Some((xs, ys))) = (grid_step, &rendered.grid) {
        payload["grid"] = json!({
            "step": step,
            "x": xs,
            "y": ys,
            "color": "#FF00FF",
            "opacity": 0.55,
            "note": "grid lines are an overlay only; neither the document nor non_transparent_pixels include them",
        });
    }
}

fn run(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["document_id", "max_width", "max_height", "crop", "grid"])?;
    let document_id = args.str("document_id")?.to_owned();
    let max_width = args.opt_u32("max_width", 8, MAX_EDGE, DEFAULT_EDGE)?;
    let max_height = args.opt_u32("max_height", 8, MAX_EDGE, DEFAULT_EDGE)?;
    let grid_step = parse_grid(&args)?;

    let entry = ctx.doc(&document_id)?;
    let (width, height) = entry.doc.dimensions();
    let crop = parse_crop(&args, width, height)?;
    ctx.checkpoint("preview was cancelled before rendering")?;
    let snapshot = entry.doc.snapshot();
    let rendered = render_snapshot(
        &snapshot,
        width,
        height,
        crop,
        max_width,
        max_height,
        grid_step,
        ctx.cancel,
        ctx.progress,
    )?;

    let mut payload = json!({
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
    });
    render_extras(&mut payload, crop, grid_step, &rendered);
    Ok(payload)
}

fn layer_run(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&[
        "document_id",
        "layer_id",
        "max_width",
        "max_height",
        "crop",
        "grid",
    ])?;
    let document_id = args.str("document_id")?.to_owned();
    let layer_id = args.u64("layer_id")?;
    let max_width = args.opt_u32("max_width", 8, MAX_EDGE, DEFAULT_EDGE)?;
    let max_height = args.opt_u32("max_height", 8, MAX_EDGE, DEFAULT_EDGE)?;
    let grid_step = parse_grid(&args)?;

    let entry = ctx.doc(&document_id)?;
    let (width, height) = entry.doc.dimensions();
    let crop = parse_crop(&args, width, height)?;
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
        crop,
        max_width,
        max_height,
        grid_step,
        ctx.cancel,
        ctx.progress,
    )?;

    let mut payload = json!({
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
    });
    render_extras(&mut payload, crop, grid_step, &rendered);
    Ok(payload)
}

/// Shared render path: size the proxy (never enlarging), point-sample the
/// snapshot, straighten the premultiplied alpha, optionally overlay the
/// coordinate grid and encode PNG.
#[allow(clippy::too_many_arguments)]
fn render_snapshot(
    snapshot: &DocumentSnapshot,
    doc_width: u32,
    doc_height: u32,
    crop: Option<Crop>,
    max_width: u32,
    max_height: u32,
    grid_step: Option<u32>,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
) -> ToolResult<Rendered> {
    let region = crop.unwrap_or(Crop {
        x: 0.0,
        y: 0.0,
        width: f64::from(doc_width),
        height: f64::from(doc_height),
    });
    let scale = f64::min(
        f64::min(
            max_width as f64 / region.width,
            max_height as f64 / region.height,
        ),
        1.0,
    );
    let out_width = ((region.width * scale).round() as u32).max(1);
    let out_height = ((region.height * scale).round() as u32).max(1);

    let grid = match grid_step {
        Some(step) => {
            let xs = grid_coordinates(step, region.x, region.width);
            let ys = grid_coordinates(step, region.y, region.height);
            if xs.len() > 512 || ys.len() > 512 {
                return Err(ToolError::invalid(
                    "grid",
                    format!(
                        "grid step {step} yields {} x {} lines for this region; at most 512 lines \
                         per axis are allowed, use a larger step",
                        xs.len(),
                        ys.len()
                    ),
                ));
            }
            Some((xs, ys))
        }
        None => None,
    };

    progress.report(0, Some(1), "rendering preview");

    let request = RenderRequest {
        region: Region {
            x: region.x,
            y: region.y,
            width: region.width,
            height: region.height,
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
    let (mut straight, visible) = straighten(&premultiplied);
    if let Some((xs, ys)) = &grid {
        overlay_grid(
            &mut straight,
            out_width,
            out_height,
            scale,
            region.x,
            region.y,
            xs,
            ys,
        );
    }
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
        grid,
    })
}

/// Draw the coordinate grid into the straight-alpha RGBA8 buffer. Lines blend
/// over the proxy with 55% magenta so they stay readable on light and dark art.
#[allow(clippy::too_many_arguments)]
fn overlay_grid(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    scale: f64,
    origin_x: f64,
    origin_y: f64,
    x_lines: &[f64],
    y_lines: &[f64],
) {
    let width_usize = width as usize;
    let height_usize = height as usize;
    for &doc_x in x_lines {
        let column = ((doc_x - origin_x) * scale).round() as i64;
        if column < 0 || column >= width as i64 {
            continue;
        }
        let column = column as usize;
        for row in 0..height_usize {
            let offset = (row * width_usize + column) * 4;
            blend_grid_line(&mut rgba[offset..offset + 4]);
        }
    }
    for &doc_y in y_lines {
        let row = ((doc_y - origin_y) * scale).round() as i64;
        if row < 0 || row >= height as i64 {
            continue;
        }
        let start = row as usize * width_usize * 4;
        for column in 0..width_usize {
            let offset = start + column * 4;
            blend_grid_line(&mut rgba[offset..offset + 4]);
        }
    }
}

fn blend_grid_line(pixel: &mut [u8]) {
    const LINE: [f32; 3] = [255.0, 0.0, 255.0];
    const ALPHA: f32 = 0.55;
    let source_alpha = f32::from(pixel[3]) / 255.0;
    let out_alpha = ALPHA + source_alpha * (1.0 - ALPHA);
    for channel in 0..3 {
        let straight = f32::from(pixel[channel]);
        let value = (LINE[channel] * ALPHA + straight * source_alpha * (1.0 - ALPHA)) / out_alpha;
        pixel[channel] = value.round().clamp(0.0, 255.0) as u8;
    }
    pixel[3] = (out_alpha * 255.0).round().clamp(0.0, 255.0) as u8;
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
