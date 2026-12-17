//! `analyze_reference` / `trace_reference` — read a reference image and turn it
//! into painting instructions.
//!
//! `analyze_reference` decodes an image file through the kernel's own readers,
//! samples it on a bounded raster and returns a quantised palette with coverage
//! shares plus a coarse index grid, so an agent can plan colours and placement
//! from numbers instead of guessing from a thumbnail.
//!
//! `trace_reference` paints a target document from that reference in one of two
//! styles:
//!
//! - `flat`: posterise the reference to `colors`, extract connected regions,
//!   trace each region's outer boundary into a simplified polygon and fill it
//!   with the region colour (kernel polygon selection + `bucket_fill`), outer
//!   regions first so holes are painted back on top;
//! - `strokes`: deterministic stratified stroke passes (large to small) along
//!   the local edge direction, each stroke one kernel brush command.
//!
//! Both styles map the reference onto the document's aspect ratio (stretch to
//! fit) and flatten transparent reference pixels over white. All work happens
//! on a bounded `resolution`-edge raster; polygons/strokes are scaled into
//! document coordinates afterwards.

use crate::color::Color;
use crate::json::Args;
use crate::tools::{document_id_schema, layer_id_schema, Ctx, Tool};
use crate::{error::ToolError, error::ToolResult};
use paint_core::{
    BrushCatalog, BrushDefinition, BucketFill, Document, DocumentOptions, InputPoint, Selection,
    SelectionOperation, SelectionShape, Tool as InputTool,
};
use paint_render::{
    render_sampled_preview, FramePixels, PixelFormat, Region, RenderError, RenderRequest,
};
use paint_storage::ScratchSpace;
use paint_task::CancellationToken;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::f64::consts::PI;
use std::path::Path;
use std::sync::Arc;

const MIN_RESOLUTION: u32 = 32;
const MAX_RESOLUTION: u32 = 1024;
const MAX_COLORS: u32 = 32;
const MAX_REGIONS: u32 = 1024;
const MIN_STROKES: u32 = 3;
const MAX_STROKES: u32 = 3000;
/// Kernel polygon selections accept at most 4096 points.
const MAX_POLYGON_POINTS: usize = 4000;

// --- tools -----------------------------------------------------------------

pub fn analyze_tool() -> Tool {
    Tool {
        name: "analyze_reference",
        description: "Decode a local image (png/jpeg/webp/ora), sample it on a bounded raster and \
                      return a quantised palette (hex, rgb, share), the original and sampled \
                      dimensions, and a coarse grid of palette indices (longer side 16 cells, \
                      top-left origin). Read-only: useful for planning colours and placement \
                      before painting with trace_reference or by hand.",
        input_schema: analyze_schema,
        handler: analyze,
    }
}

pub fn trace_tool() -> Tool {
    Tool {
        name: "trace_reference",
        description: "Paint a raster layer of a document from a reference image. style \"flat\": \
                      posterise the reference to `colors`, trace each connected region's outer \
                      contour and fill it with polygon-selection bucket fills (outer regions \
                      first, so holes come back on top; each region is one selection plus one fill \
                      history command). style \"strokes\": layered painterly brush strokes along \
                      the local edge direction, large to small (each stroke is one brush history \
                      command). The reference is stretched to the document's aspect ratio, \
                      flattened over white, and analysed on a bounded raster of `resolution` long \
                      edge. The document selection is restored afterwards.",
        input_schema: trace_schema,
        handler: trace,
    }
}

fn analyze_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "minLength": 1, "description": "Local image file to analyse." },
            "max_colors": {
                "type": "integer", "minimum": 2, "maximum": MAX_COLORS, "default": 8,
                "description": "Palette size produced by median-cut quantisation."
            },
            "resolution": {
                "type": "integer", "minimum": MIN_RESOLUTION, "maximum": MAX_RESOLUTION, "default": 256,
                "description": "Long edge of the sampling raster; larger keeps finer colour detail."
            }
        },
        "required": ["path"],
        "additionalProperties": false
    })
}

fn trace_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "path": { "type": "string", "minLength": 1, "description": "Local reference image (png/jpeg/webp/ora)." },
            "style": {
                "type": "string",
                "enum": ["flat", "strokes"],
                "default": "flat",
                "description": "\"flat\" = posterised region fills; \"strokes\" = layered brush strokes."
            },
            "layer_id": layer_id_schema("Raster pixel layer to paint. Defaults to the active layer; masks, groups and image layers are rejected."),
            "resolution": {
                "type": "integer", "minimum": MIN_RESOLUTION, "maximum": MAX_RESOLUTION, "default": 512,
                "description": "Long edge of the working raster the reference is sampled onto."
            },
            "colors": {
                "type": "integer", "minimum": 2, "maximum": MAX_COLORS, "default": 8,
                "description": "flat only: palette size."
            },
            "min_area": {
                "type": "integer", "minimum": 1, "maximum": 1000000, "default": 16,
                "description": "flat only: regions with fewer working-raster pixels than this are left unpainted (they keep the colour painted beneath them)."
            },
            "simplify": {
                "type": "number", "minimum": 0, "maximum": 10, "default": 0.8,
                "description": "flat only: Douglas-Peucker tolerance in working-raster pixels for region outlines."
            },
            "max_regions": {
                "type": "integer", "minimum": 1, "maximum": MAX_REGIONS, "default": 256,
                "description": "flat only: paint at most this many regions (largest first)."
            },
            "brush": {
                "type": "string", "minLength": 1, "default": "round-pressure",
                "description": "strokes only: built-in brush preset id (round-pressure, round-fine, round-translucent, round-wide)."
            },
            "stroke_count": {
                "type": "integer", "minimum": MIN_STROKES, "maximum": MAX_STROKES, "default": 800,
                "description": "strokes only: approximate number of strokes (split 20% / 30% / 50% across large, medium and small passes)."
            },
            "max_size": {
                "type": "number", "minimum": 2, "maximum": 400,
                "description": "strokes only: largest stroke diameter in document pixels. Default: min(doc width, height) / 8, clamped to 4..=128."
            }
        },
        "required": ["document_id", "path"],
        "additionalProperties": false
    })
}

// --- reference loading -----------------------------------------------------

struct Raster {
    width: u32,
    height: u32,
    rgb: Vec<[u8; 3]>,
}

fn map_render_error(error: RenderError) -> ToolError {
    match error {
        RenderError::Cancelled => ToolError::cancelled("reference sampling was cancelled"),
        RenderError::InvalidRequest => {
            ToolError::invalid("resolution", "the sampling raster was rejected")
        }
        RenderError::ResourceLimit => ToolError::new(
            crate::error::RESOURCE_LIMIT,
            "the sampling raster exceeds the render budget",
        )
        .with_hint("lower resolution"),
        RenderError::Storage(message) => {
            ToolError::new(crate::error::IO_ERROR, format!("render failed: {message}"))
        }
    }
}

fn open_reference(
    path: &str,
    cancel: &CancellationToken,
    storage: Arc<ScratchSpace>,
) -> ToolResult<Document> {
    let (mut doc, _format) =
        paint_io::load_with_storage(Path::new(path), cancel, DocumentOptions::default(), storage)?;
    // Same pinned CPU executor as imported documents in this server.
    doc.set_compute_executor(Arc::new(paint_ops::Cpu))?;
    Ok(doc)
}

fn rasterize(
    doc: &Document,
    width: u32,
    height: u32,
    cancel: &CancellationToken,
) -> ToolResult<Raster> {
    let (doc_width, doc_height) = doc.dimensions();
    let snapshot = doc.snapshot();
    let request = RenderRequest {
        region: Region {
            x: 0.0,
            y: 0.0,
            width: f64::from(doc_width),
            height: f64::from(doc_height),
        },
        width,
        height,
        format: PixelFormat::SrgbRgba8Premultiplied,
    };
    let frame = render_sampled_preview(&snapshot, request, cancel).map_err(map_render_error)?;
    let premultiplied = match frame.pixels {
        FramePixels::Srgb(bytes) => bytes,
        FramePixels::Linear(values) => values
            .iter()
            .flat_map(|p| paint_render::display_pixel(*p))
            .collect(),
    };
    let mut rgb = Vec::with_capacity((width as usize) * (height as usize));
    for pixel in premultiplied.as_chunks::<4>().0 {
        let alpha = u16::from(pixel[3]);
        // Premultiplied sRGB composited over white is c + (255 - a).
        let over_white = |channel: u8| (u16::from(channel) + 255 - alpha).min(255) as u8;
        rgb.push([
            over_white(pixel[0]),
            over_white(pixel[1]),
            over_white(pixel[2]),
        ]);
    }
    let expected = (width as usize) * (height as usize);
    if rgb.len() != expected {
        return Err(ToolError::internal(format!(
            "reference render returned {} pixels, expected {expected}",
            rgb.len()
        )));
    }
    Ok(Raster { width, height, rgb })
}

fn working_size(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    let longest = width.max(height).max(1);
    if longest <= max_edge {
        return (width.max(1), height.max(1));
    }
    let scale = f64::from(max_edge) / f64::from(longest);
    (
        ((f64::from(width) * scale).round() as u32).max(1),
        ((f64::from(height) * scale).round() as u32).max(1),
    )
}

fn round4(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

fn hex(color: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", color[0], color[1], color[2])
}

// --- palette ---------------------------------------------------------------

/// Median-cut palette: repeatedly split the box with the widest channel range
/// at its median until `max_colors` boxes exist or nothing can be split.
fn quantize(rgb: &[[u8; 3]], max_colors: usize) -> Vec<[u8; 3]> {
    let mut boxes: Vec<Vec<[u8; 3]>> = vec![rgb.to_vec()];
    while boxes.len() < max_colors {
        let mut best: Option<(usize, usize, u8, u8, u8)> = None;
        for (index, pixels) in boxes.iter().enumerate() {
            if pixels.len() < 2 {
                continue;
            }
            let mut low = [255u8; 3];
            let mut high = [0u8; 3];
            for pixel in pixels {
                for channel in 0..3 {
                    low[channel] = low[channel].min(pixel[channel]);
                    high[channel] = high[channel].max(pixel[channel]);
                }
            }
            let mut channel = 0usize;
            for candidate in 1..3 {
                if high[candidate] - low[candidate] > high[channel] - low[channel] {
                    channel = candidate;
                }
            }
            let range = high[channel] - low[channel];
            if range == 0 {
                continue;
            }
            if best.is_none_or(|(_, _, _, _, best_range)| range > best_range) {
                best = Some((index, channel, low[channel], high[channel], range));
            }
        }
        let Some((index, channel, low, high, _)) = best else {
            break;
        };
        let mut pixels = boxes.swap_remove(index);
        pixels.sort_unstable_by_key(|pixel| pixel[channel]);
        // Split at the middle of the channel's value range rather than at the
        // median index: a dominant background would otherwise drag half of
        // itself into the minority colour's box.
        let middle_value = (u16::from(low) + u16::from(high)) / 2;
        let mut split = pixels.partition_point(|pixel| u16::from(pixel[channel]) <= middle_value);
        if split == 0 || split >= pixels.len() {
            split = pixels.len() / 2;
        }
        let upper = pixels.split_off(split);
        boxes.push(pixels);
        boxes.push(upper);
    }
    let mut palette: Vec<[u8; 3]> = Vec::new();
    for pixels in boxes {
        if pixels.is_empty() {
            continue;
        }
        let count = pixels.len() as u64;
        let mut sum = [0u64; 3];
        for pixel in &pixels {
            for channel in 0..3 {
                sum[channel] += u64::from(pixel[channel]);
            }
        }
        let color = [
            (sum[0] / count) as u8,
            (sum[1] / count) as u8,
            (sum[2] / count) as u8,
        ];
        if !palette.contains(&color) {
            palette.push(color);
        }
    }
    if palette.is_empty() {
        palette.push([0, 0, 0]);
    }
    palette
}

fn nearest_label(pixel: [u8; 3], palette: &[[u8; 3]]) -> usize {
    let mut best = 0usize;
    let mut best_distance = u32::MAX;
    for (index, color) in palette.iter().enumerate() {
        let dr = i32::from(pixel[0]) - i32::from(color[0]);
        let dg = i32::from(pixel[1]) - i32::from(color[1]);
        let db = i32::from(pixel[2]) - i32::from(color[2]);
        let distance = (dr * dr + dg * dg + db * db) as u32;
        if distance < best_distance {
            best_distance = distance;
            best = index;
        }
    }
    best
}

fn assign_labels(rgb: &[[u8; 3]], palette: &[[u8; 3]]) -> Vec<u16> {
    rgb.iter()
        .map(|pixel| nearest_label(*pixel, palette) as u16)
        .collect()
}

// --- analyze_reference -----------------------------------------------------

fn analyze(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["path", "max_colors", "resolution"])?;
    let path = args.str("path")?.to_owned();
    let max_colors = args.opt_u32("max_colors", 2, MAX_COLORS, 8)? as usize;
    let resolution = args.opt_u32("resolution", MIN_RESOLUTION, MAX_RESOLUTION, 256)?;
    ctx.checkpoint("analyze_reference was cancelled before reading the image")?;

    let storage = Arc::clone(ctx.docs.storage());
    let doc = open_reference(&path, ctx.cancel, storage)?;
    let (width, height) = doc.dimensions();
    let (sample_width, sample_height) = working_size(width, height, resolution);
    let raster = rasterize(&doc, sample_width, sample_height, ctx.cancel)?;
    drop(doc);

    let palette = quantize(&raster.rgb, max_colors);
    let mut labels = assign_labels(&raster.rgb, &palette);
    let total = labels.len().max(1) as f64;
    let mut counts = vec![0u64; palette.len()];
    for label in &labels {
        counts[*label as usize] += 1;
    }
    // Dominant colour first; palette indices in the reply follow this order.
    let mut order: Vec<usize> = (0..palette.len()).collect();
    order.sort_by(|a, b| counts[*b].cmp(&counts[*a]).then(a.cmp(b)));
    let sorted_palette: Vec<[u8; 3]> = order.iter().map(|index| palette[*index]).collect();
    let mut remap = vec![0u16; palette.len()];
    for (new_index, old_index) in order.iter().enumerate() {
        remap[*old_index] = new_index as u16;
    }
    for label in &mut labels {
        *label = remap[*label as usize];
    }
    let sorted_counts: Vec<u64> = order.iter().map(|index| counts[*index]).collect();

    let (cols, rows) = {
        let long = 16u32;
        if raster.width >= raster.height {
            let cols = long.min(raster.width).max(1);
            let rows = ((f64::from(cols) * f64::from(raster.height) / f64::from(raster.width))
                .round() as u32)
                .clamp(1, 16);
            (cols, rows)
        } else {
            let rows = long.min(raster.height).max(1);
            let cols = ((f64::from(rows) * f64::from(raster.width) / f64::from(raster.height))
                .round() as u32)
                .clamp(1, 16);
            (cols, rows)
        }
    };
    let mut cells: Vec<Vec<u16>> = Vec::with_capacity(rows as usize);
    for row in 0..rows {
        let y0 = row * raster.height / rows;
        let y1 = (((row + 1) * raster.height) / rows)
            .max(y0 + 1)
            .min(raster.height);
        let mut cell_row = Vec::with_capacity(cols as usize);
        for col in 0..cols {
            let x0 = col * raster.width / cols;
            let x1 = (((col + 1) * raster.width) / cols)
                .max(x0 + 1)
                .min(raster.width);
            let mut sum = [0u64; 3];
            let mut count = 0u64;
            for y in y0..y1 {
                for x in x0..x1 {
                    let pixel = raster.rgb[(y * raster.width + x) as usize];
                    for channel in 0..3 {
                        sum[channel] += u64::from(pixel[channel]);
                    }
                    count += 1;
                }
            }
            let count = count.max(1);
            let average = [
                (sum[0] / count) as u8,
                (sum[1] / count) as u8,
                (sum[2] / count) as u8,
            ];
            cell_row.push(nearest_label(average, &sorted_palette) as u16);
        }
        cells.push(cell_row);
    }

    let palette_json: Vec<Value> = sorted_palette
        .iter()
        .enumerate()
        .map(|(index, color)| {
            json!({
                "index": index,
                "color": hex(*color),
                "rgb": [color[0], color[1], color[2]],
                "share": round4(sorted_counts[index] as f64 / total),
            })
        })
        .collect();

    Ok(json!({
        "ok": true,
        "path": path,
        "width": width,
        "height": height,
        "sample": { "width": raster.width, "height": raster.height, "resolution": resolution },
        "palette": palette_json,
        "grid": {
            "cols": cols,
            "rows": rows,
            "cells": cells,
            "note": "each cell is the palette index of that cell's average colour; row-major from the top-left",
        },
    }))
}

// --- flat tracing ----------------------------------------------------------

struct FlatOptions {
    colors: usize,
    min_area: u64,
    simplify: f64,
    max_regions: usize,
}

struct FlatRegion {
    color: [u8; 3],
    area: u64,
    /// Centre of the region's top-left-most pixel in working-raster coordinates.
    anchor: (f64, f64),
    /// Outer contour in working-raster pixel-edge coordinates.
    points: Vec<(f64, f64)>,
}

/// One connected region: its palette label and the raster pixels it covers.
type RegionPixels = (u16, Vec<(u32, u32)>);

fn components(labels: &[u16], width: u32, height: u32, min_area: u64) -> (Vec<RegionPixels>, u64) {
    let total = (width as usize) * (height as usize);
    let mut visited = vec![false; total];
    let mut stack: Vec<usize> = Vec::new();
    let mut regions = Vec::new();
    let mut dropped_small = 0u64;
    for start in 0..total {
        if visited[start] {
            continue;
        }
        let label = labels[start];
        visited[start] = true;
        stack.clear();
        stack.push(start);
        let mut pixels: Vec<(u32, u32)> = Vec::new();
        while let Some(index) = stack.pop() {
            let x = index as u32 % width;
            let y = index as u32 / width;
            pixels.push((x, y));
            if x > 0 {
                let neighbor = index - 1;
                if !visited[neighbor] && labels[neighbor] == label {
                    visited[neighbor] = true;
                    stack.push(neighbor);
                }
            }
            if x + 1 < width {
                let neighbor = index + 1;
                if !visited[neighbor] && labels[neighbor] == label {
                    visited[neighbor] = true;
                    stack.push(neighbor);
                }
            }
            if y > 0 {
                let neighbor = index - width as usize;
                if !visited[neighbor] && labels[neighbor] == label {
                    visited[neighbor] = true;
                    stack.push(neighbor);
                }
            }
            if y + 1 < height {
                let neighbor = index + width as usize;
                if !visited[neighbor] && labels[neighbor] == label {
                    visited[neighbor] = true;
                    stack.push(neighbor);
                }
            }
        }
        if pixels.len() as u64 >= min_area {
            regions.push((label, pixels));
        } else {
            dropped_small += 1;
        }
    }
    (regions, dropped_small)
}

/// Trace all boundary loops of a 4-connected pixel set and return the one with
/// the largest signed area, i.e. the outer contour (hole loops are smaller and
/// opposite-signed). Interior is kept on the right of every directed edge.
fn outer_contour(pixels: &[(u32, u32)]) -> Vec<(i32, i32)> {
    let set: HashSet<(i32, i32)> = pixels.iter().map(|&(x, y)| (x as i32, y as i32)).collect();
    let mut edges: HashMap<(i32, i32), Vec<(i32, i32)>> = HashMap::new();
    for &(x, y) in &set {
        if !set.contains(&(x, y - 1)) {
            edges.entry((x, y)).or_default().push((x + 1, y));
        }
        if !set.contains(&(x + 1, y)) {
            edges.entry((x + 1, y)).or_default().push((x + 1, y + 1));
        }
        if !set.contains(&(x, y + 1)) {
            edges.entry((x + 1, y + 1)).or_default().push((x, y + 1));
        }
        if !set.contains(&(x - 1, y)) {
            edges.entry((x, y + 1)).or_default().push((x, y));
        }
    }
    let mut starts: Vec<(i32, i32)> = edges.keys().copied().collect();
    starts.sort_unstable();
    let mut used: HashSet<((i32, i32), (i32, i32))> = HashSet::new();
    let mut best: Vec<(i32, i32)> = Vec::new();
    let mut best_area = i64::MIN;
    for start in starts {
        let has_unused = edges
            .get(&start)
            .is_some_and(|ends| ends.iter().any(|end| !used.contains(&(start, *end))));
        if !has_unused {
            continue;
        }
        let mut loop_vertices: Vec<(i32, i32)> = vec![start];
        let mut current = start;
        let mut incoming: Option<(i32, i32)> = None;
        while let Some(ends) = edges.get(&current) {
            let mut chosen: Option<(i32, i32, i32)> = None;
            for &end in ends {
                if used.contains(&(current, end)) {
                    continue;
                }
                let direction = (end.0 - current.0, end.1 - current.1);
                let score = match incoming {
                    // Prefer the right-most turn (screen coordinates, y down) so
                    // pinch vertices keep one consistent interior side.
                    Some(previous) => previous.0 * direction.1 - previous.1 * direction.0,
                    None => 0,
                };
                if chosen.is_none_or(|(_, _, best_score)| score > best_score) {
                    chosen = Some((end.0, end.1, score));
                }
            }
            let Some((next_x, next_y, _)) = chosen else {
                break;
            };
            let next = (next_x, next_y);
            used.insert((current, next));
            incoming = Some((next.0 - current.0, next.1 - current.1));
            current = next;
            if current == start {
                break;
            }
            loop_vertices.push(current);
        }
        if loop_vertices.len() < 4 {
            continue;
        }
        let area = signed_area2(&loop_vertices);
        if area > best_area {
            best_area = area;
            best = loop_vertices;
        }
    }
    best
}

fn signed_area2(vertices: &[(i32, i32)]) -> i64 {
    let mut sum = 0i64;
    for index in 0..vertices.len() {
        let (x0, y0) = vertices[index];
        let (x1, y1) = vertices[(index + 1) % vertices.len()];
        sum += i64::from(x0) * i64::from(y1) - i64::from(x1) * i64::from(y0);
    }
    sum
}

fn point_segment_distance(px: f64, py: f64, ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    let dx = bx - ax;
    let dy = by - ay;
    let length2 = dx * dx + dy * dy;
    if length2 <= f64::EPSILON {
        return ((px - ax).powi(2) + (py - ay).powi(2)).sqrt();
    }
    let t = (((px - ax) * dx + (py - ay) * dy) / length2).clamp(0.0, 1.0);
    let cx = ax + t * dx;
    let cy = ay + t * dy;
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
}

fn simplify_chain(points: &[(f64, f64)], epsilon: f64) -> Vec<(f64, f64)> {
    if points.len() < 3 {
        return points.to_vec();
    }
    let (ax, ay) = points[0];
    let (bx, by) = *points.last().expect("non-empty chain");
    let mut index = 0usize;
    let mut max_distance = -1.0f64;
    for (i, &(px, py)) in points.iter().enumerate().take(points.len() - 1).skip(1) {
        let distance = point_segment_distance(px, py, ax, ay, bx, by);
        if distance > max_distance {
            max_distance = distance;
            index = i;
        }
    }
    if max_distance > epsilon {
        let mut left = simplify_chain(&points[..=index], epsilon);
        let right = simplify_chain(&points[index..], epsilon);
        left.pop();
        left.extend(right);
        left
    } else {
        vec![points[0], *points.last().expect("non-empty chain")]
    }
}

fn simplify_closed(points: &[(f64, f64)], epsilon: f64) -> Vec<(f64, f64)> {
    if points.len() <= 4 || epsilon <= 0.0 {
        return points.to_vec();
    }
    let start = points[0];
    let far = (1..points.len())
        .max_by(|&a, &b| {
            let da = (points[a].0 - start.0).powi(2) + (points[a].1 - start.1).powi(2);
            let db = (points[b].0 - start.0).powi(2) + (points[b].1 - start.1).powi(2);
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
        .unwrap_or(1);
    let simplified_a = simplify_chain(&points[..=far], epsilon);
    let mut chain_b: Vec<(f64, f64)> = points[far..].to_vec();
    chain_b.push(points[0]);
    let simplified_b = simplify_chain(&chain_b, epsilon);
    let mut out = simplified_a;
    // `out` already ends at the far point; append b's interior only (b starts
    // at the far point and ends at the start point, both already present).
    if simplified_b.len() >= 2 {
        out.extend_from_slice(&simplified_b[1..simplified_b.len() - 1]);
    }
    if out.len() < 3 {
        points.to_vec()
    } else {
        out
    }
}

fn point_in_polygon(x: f64, y: f64, points: &[(f64, f64)]) -> bool {
    let mut inside = false;
    let mut previous = points.len() - 1;
    for index in 0..points.len() {
        let (xi, yi) = points[index];
        let (xj, yj) = points[previous];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        previous = index;
    }
    inside
}

struct FlatPlan {
    regions: Vec<FlatRegion>,
    found: u64,
    dropped_small: u64,
    dropped_limit: u64,
}

fn plan_flat(raster: &Raster, palette: &[[u8; 3]], options: &FlatOptions) -> FlatPlan {
    let labels = assign_labels(&raster.rgb, palette);
    let (mut raw, dropped_small) =
        components(&labels, raster.width, raster.height, options.min_area);
    let found = raw.len() as u64;
    raw.sort_by(|a, b| {
        b.1.len().cmp(&a.1.len()).then_with(|| {
            let a_min = a.1.iter().map(|&(x, y)| (y, x)).min().unwrap_or((0, 0));
            let b_min = b.1.iter().map(|&(x, y)| (y, x)).min().unwrap_or((0, 0));
            a_min.cmp(&b_min)
        })
    });
    let dropped_limit = found.saturating_sub(options.max_regions as u64);
    raw.truncate(options.max_regions);

    let mut regions = Vec::new();
    for (label, pixels) in raw {
        let contour = outer_contour(&pixels);
        if contour.len() < 4 {
            continue;
        }
        let ring: Vec<(f64, f64)> = contour
            .iter()
            .map(|&(x, y)| (f64::from(x), f64::from(y)))
            .collect();
        let mut epsilon = options.simplify;
        let mut simplified = simplify_closed(&ring, epsilon);
        let mut guard = 0;
        while simplified.len() > MAX_POLYGON_POINTS && guard < 24 {
            epsilon = if epsilon <= 0.0 { 0.5 } else { epsilon * 2.0 };
            simplified = simplify_closed(&ring, epsilon);
            guard += 1;
        }
        if simplified.len() > MAX_POLYGON_POINTS {
            let step = simplified.len().div_ceil(MAX_POLYGON_POINTS);
            simplified = simplified.into_iter().step_by(step).collect();
        }
        if simplified.len() < 3 {
            continue;
        }
        let top_left = pixels
            .iter()
            .copied()
            .map(|(x, y)| (y, x))
            .min()
            .unwrap_or((0, 0));
        regions.push(FlatRegion {
            color: palette[label as usize],
            area: pixels.len() as u64,
            anchor: (f64::from(top_left.1) + 0.5, f64::from(top_left.0) + 0.5),
            points: simplified,
        });
    }

    // Outer regions must be painted before the regions nested inside them (holes
    // and islands), which is containment depth; larger first breaks ties.
    let depths: Vec<usize> = regions
        .iter()
        .enumerate()
        .map(|(index, region)| {
            regions
                .iter()
                .enumerate()
                .filter(|(other, candidate)| {
                    *other != index
                        && point_in_polygon(region.anchor.0, region.anchor.1, &candidate.points)
                })
                .count()
        })
        .collect();
    let mut order: Vec<usize> = (0..regions.len()).collect();
    order.sort_by(|&a, &b| {
        depths[a]
            .cmp(&depths[b])
            .then_with(|| regions[b].area.cmp(&regions[a].area))
            .then_with(|| a.cmp(&b))
    });
    let regions = order
        .into_iter()
        .map(|index| {
            let region = &regions[index];
            FlatRegion {
                color: region.color,
                area: region.area,
                anchor: region.anchor,
                points: region.points.clone(),
            }
        })
        .collect();

    FlatPlan {
        regions,
        found,
        dropped_small,
        dropped_limit,
    }
}

struct FlatReport {
    found: u64,
    dropped_small: u64,
    dropped_limit: u64,
    painted: u64,
    points_total: usize,
    selection_restored: bool,
    palette: Vec<([u8; 3], f64)>,
}

#[allow(clippy::too_many_arguments)]
fn paint_flat(
    doc: &mut Document,
    doc_width: u32,
    doc_height: u32,
    raster: &Raster,
    options: &FlatOptions,
    cancel: &CancellationToken,
    progress: &dyn crate::call::ProgressSink,
) -> ToolResult<FlatReport> {
    let palette = quantize(&raster.rgb, options.colors);
    let plan = plan_flat(raster, &palette, options);

    let total_pixels = raster.rgb.len().max(1) as u64;
    let mut counts = vec![0u64; palette.len()];
    let labels = assign_labels(&raster.rgb, &palette);
    for label in &labels {
        counts[*label as usize] += 1;
    }
    let shares: Vec<([u8; 3], f64)> = palette
        .iter()
        .enumerate()
        .map(|(index, color)| (*color, round4(counts[index] as f64 / total_pixels as f64)))
        .collect();

    let scale_x = f64::from(doc_width) / f64::from(raster.width);
    let scale_y = f64::from(doc_height) / f64::from(raster.height);
    let original_selection: Selection = doc.selection().clone();
    let total = plan.regions.len() as u64;
    let mut painted = 0u64;
    let mut points_total = 0usize;

    progress.report(0, Some(total), "fill regions");
    for region in &plan.regions {
        if cancel.is_cancelled() {
            return Err(ToolError::cancelled(format!(
                "trace was cancelled after {painted} region(s); filled regions stay on the layer"
            )));
        }
        // Snap to a 1/256 px dyadic grid: the kernel derives a polygon's bounding
        // box as min and (max - min) and validates every point against
        // min + (max - min), which can round an ulp below max for arbitrary
        // scaled floats. Dyadic coordinates keep that arithmetic exact.
        let snap = |value: f64| (value * 256.0).round() / 256.0;
        let points: Vec<[f64; 2]> = region
            .points
            .iter()
            .map(|&(x, y)| [snap(x * scale_x), snap(y * scale_y)])
            .collect();
        points_total += points.len();
        let polygon = SelectionShape::polygon(points, true, 0.0)?;
        let selection =
            doc.selection()
                .apply(polygon, SelectionOperation::Replace, doc_width, doc_height)?;
        doc.set_selection(selection)?;
        let seed_x =
            ((region.anchor.0 * scale_x).floor() as i64).clamp(0, i64::from(doc_width) - 1) as u32;
        let seed_y =
            ((region.anchor.1 * scale_y).floor() as i64).clamp(0, i64::from(doc_height) - 1) as u32;
        let color = Color {
            srgb: [
                f64::from(region.color[0]) / 255.0,
                f64::from(region.color[1]) / 255.0,
                f64::from(region.color[2]) / 255.0,
                1.0,
            ],
        }
        .pixel()?;
        doc.bucket_fill(BucketFill {
            x: seed_x,
            y: seed_y,
            color,
            opacity: 1.0,
            tolerance: 255,
            antialias: true,
            contiguous: false,
            all_layers: false,
        })?;
        painted += 1;
        progress.report(painted, Some(total), "fill regions");
    }

    let selection_restored = if doc.selection() != &original_selection {
        doc.set_selection(original_selection)?;
        true
    } else {
        true
    };

    Ok(FlatReport {
        found: plan.found,
        dropped_small: plan.dropped_small,
        dropped_limit: plan.dropped_limit,
        painted,
        points_total,
        selection_restored,
        palette: shares,
    })
}

// --- stroke tracing --------------------------------------------------------

struct StrokeOptions {
    stroke_count: usize,
    max_size: Option<f64>,
}

struct PassReport {
    size: f64,
    cells: u64,
    drawn: u64,
}

struct StrokesReport {
    passes: Vec<PassReport>,
    requested: usize,
    attempted: u64,
    drawn: u64,
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn range(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * self.unit()
    }
}

fn pixel_at(raster: &Raster, x: i64, y: i64) -> [u8; 3] {
    let x = x.clamp(0, i64::from(raster.width) - 1) as usize;
    let y = y.clamp(0, i64::from(raster.height) - 1) as usize;
    raster.rgb[y * raster.width as usize + x]
}

fn luma(pixel: [u8; 3]) -> f64 {
    0.299 * f64::from(pixel[0]) + 0.587 * f64::from(pixel[1]) + 0.114 * f64::from(pixel[2])
}

/// Sobel gradient of luminance at (x, y), clamped at the raster border.
fn gradient(raster: &Raster, x: i64, y: i64) -> (f64, f64) {
    let sample = |dx: i64, dy: i64| luma(pixel_at(raster, x + dx, y + dy));
    let gx = -sample(-1, -1) - 2.0 * sample(-1, 0) - sample(-1, 1)
        + sample(1, -1)
        + 2.0 * sample(1, 0)
        + sample(1, 1);
    let gy = -sample(-1, -1) - 2.0 * sample(0, -1) - sample(1, -1)
        + sample(-1, 1)
        + 2.0 * sample(0, 1)
        + sample(1, 1);
    (gx, gy)
}

fn window_mean(raster: &Raster, x: i64, y: i64, radius: i64) -> [u8; 3] {
    let mut sum = [0u64; 3];
    let mut count = 0u64;
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let pixel = pixel_at(raster, x + dx, y + dy);
            for channel in 0..3 {
                sum[channel] += u64::from(pixel[channel]);
            }
            count += 1;
        }
    }
    let count = count.max(1);
    [
        (sum[0] / count) as u8,
        (sum[1] / count) as u8,
        (sum[2] / count) as u8,
    ]
}

fn input_point(x: f64, y: f64, timestamp_ns: u64) -> InputPoint {
    InputPoint {
        x,
        y,
        pressure: 1.0,
        tilt_x: 0.0,
        tilt_y: 0.0,
        rotation: 0.0,
        tangential_pressure: 0.0,
        buttons: 1,
        capabilities: 0,
        tool: InputTool::Pen,
        timestamp_ns,
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_strokes(
    doc: &mut Document,
    doc_width: u32,
    doc_height: u32,
    raster: &Raster,
    template: &BrushDefinition,
    options: &StrokeOptions,
    cancel: &CancellationToken,
    progress: &dyn crate::call::ProgressSink,
) -> ToolResult<StrokesReport> {
    // Pass split: 20% large, 30% medium, 50% small (each pass >= 1).
    let total = options.stroke_count.max(3);
    let large = (total / 5).max(1);
    let medium = ((total * 3) / 10).max(1);
    let small = total.saturating_sub(large + medium).max(1);
    let pass_counts = [large, medium, small];
    let max_size = options
        .max_size
        .unwrap_or_else(|| (f64::from(doc_width.min(doc_height)) / 8.0).clamp(4.0, 128.0));
    let sizes = [max_size, max_size * 0.42, max_size * 0.16];

    let scale_x = f64::from(doc_width) / f64::from(raster.width);
    let scale_y = f64::from(doc_height) / f64::from(raster.height);
    let scale_avg = (scale_x + scale_y) * 0.5;

    let mut rng = Rng::new(0x9E37_79B9_7F4A_7C15);
    let mut passes = Vec::new();
    let mut attempted = 0u64;
    let mut drawn = 0u64;
    let total_strokes: u64 = total as u64;
    progress.report(0, Some(total_strokes), "painting strokes");

    for (pass_index, &pass_total) in pass_counts.iter().enumerate() {
        let size_base = sizes[pass_index];
        let aspect = f64::from(raster.width) / f64::from(raster.height.max(1));
        let cols = ((pass_total as f64 * aspect).sqrt().round() as u32).max(1);
        let rows = ((pass_total as f64 / f64::from(cols)).ceil() as u32).max(1);
        let cells = u64::from(cols) * u64::from(rows);
        let mut pass_drawn = 0u64;
        for row in 0..rows {
            for col in 0..cols {
                if cancel.is_cancelled() {
                    return Err(ToolError::cancelled(format!(
                        "trace was cancelled after {drawn} stroke(s); committed strokes stay on the layer"
                    )));
                }
                // Stratified sample: one stroke per grid cell with jitter.
                let jitter_x = rng.range(-0.42, 0.42);
                let jitter_y = rng.range(-0.42, 0.42);
                let sx =
                    ((f64::from(col) + 0.5 + jitter_x) / f64::from(cols)) * f64::from(raster.width);
                let sy = ((f64::from(row) + 0.5 + jitter_y) / f64::from(rows))
                    * f64::from(raster.height);
                let wx = sx.floor().clamp(0.0, f64::from(raster.width - 1)) as i64;
                let wy = sy.floor().clamp(0.0, f64::from(raster.height - 1)) as i64;

                let size_doc = size_base * rng.range(0.75, 1.25);
                let size_work = (size_doc / scale_avg).max(1.0);
                let radius = ((size_work / 6.0).floor() as i64).clamp(0, 4);
                let color = window_mean(raster, wx, wy, radius);

                let (gx, gy) = gradient(raster, wx, wy);
                let magnitude = (gx * gx + gy * gy).sqrt();
                let mut angle = if magnitude < 1e-3 {
                    rng.range(0.0, PI)
                } else {
                    // Tangent to the edge = perpendicular to the gradient.
                    let mut tangent = (-gy).atan2(gx);
                    if rng.unit() < 0.5 {
                        tangent += PI;
                    }
                    tangent
                };
                angle += rng.range(-0.12, 0.12);
                // Direction mapped into document space (aspect included).
                let mut dx = angle.cos() * scale_x;
                let mut dy = angle.sin() * scale_y;
                let norm = (dx * dx + dy * dy).sqrt().max(f64::EPSILON);
                dx /= norm;
                dy /= norm;

                let center_x = sx * scale_x;
                let center_y = sy * scale_y;
                let length = size_doc * rng.range(1.0, 2.2);
                let curve = rng.range(-0.12, 0.12) * length;
                let half = length * 0.5;
                let start = (center_x - dx * half, center_y - dy * half);
                let middle = (center_x - dy * curve, center_y + dx * curve);
                let end = (center_x + dx * half, center_y + dy * half);

                let mut definition = template.clone();
                definition.brush.radius = ((size_doc * 0.5) as f32).clamp(0.5, 1000.0);
                definition.brush.color = Color {
                    srgb: [
                        f64::from(color[0]) / 255.0,
                        f64::from(color[1]) / 255.0,
                        f64::from(color[2]) / 255.0,
                        1.0,
                    ],
                }
                .pixel()?;

                let mut stroke_failed = None;
                if let Err(error) =
                    doc.begin_brush_stroke(definition, input_point(start.0, start.1, 0))
                {
                    return Err(error.into());
                }
                for (index, point) in [(1u64, middle), (2u64, end)] {
                    if let Err(error) =
                        doc.stroke_to(input_point(point.0, point.1, index * 8_000_000))
                    {
                        let _ = doc.cancel_stroke();
                        stroke_failed = Some(ToolError::from(error));
                        break;
                    }
                }
                if let Some(error) = stroke_failed {
                    return Err(error);
                }
                let changed = doc.end_stroke()?;
                attempted += 1;
                if changed {
                    drawn += 1;
                    pass_drawn += 1;
                }
                progress.report(
                    attempted.min(total_strokes),
                    Some(total_strokes),
                    "painting strokes",
                );
            }
        }
        passes.push(PassReport {
            size: round4(size_base),
            cells,
            drawn: pass_drawn,
        });
    }

    Ok(StrokesReport {
        passes,
        requested: total,
        attempted,
        drawn,
    })
}

// --- trace_reference -------------------------------------------------------

fn trace(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&[
        "document_id",
        "path",
        "style",
        "layer_id",
        "resolution",
        "colors",
        "min_area",
        "simplify",
        "max_regions",
        "brush",
        "stroke_count",
        "max_size",
    ])?;
    let document_id = args.str("document_id")?.to_owned();
    let path = args.str("path")?.to_owned();
    let style = args
        .opt_str("style")?
        .unwrap_or("flat")
        .to_ascii_lowercase();
    if style != "flat" && style != "strokes" {
        return Err(ToolError::invalid(
            "style",
            format!("unknown style {style:?}; use \"flat\" or \"strokes\""),
        ));
    }
    let layer_id = if args.has("layer_id") {
        Some(args.u64("layer_id")?)
    } else {
        None
    };
    let resolution = args.opt_u32("resolution", MIN_RESOLUTION, MAX_RESOLUTION, 512)?;
    let colors = args.opt_u32("colors", 2, MAX_COLORS, 8)? as usize;
    let min_area = u64::from(args.opt_u32("min_area", 1, 1_000_000, 16)?);
    let simplify = args.opt_f64("simplify", 0.0, 10.0)?.unwrap_or(0.8);
    let max_regions = args.opt_u32("max_regions", 1, MAX_REGIONS, 256)? as usize;
    let brush = args
        .opt_str("brush")?
        .unwrap_or("round-pressure")
        .to_owned();
    let stroke_count = args.opt_u32("stroke_count", MIN_STROKES, MAX_STROKES, 800)? as usize;
    let max_size = args.opt_f64("max_size", 2.0, 400.0)?;

    let mut warnings: Vec<String> = Vec::new();
    if style == "flat" {
        if args.has("brush") || args.has("stroke_count") || args.has("max_size") {
            warnings.push(
                "brush, stroke_count and max_size only apply to style \"strokes\" and were ignored"
                    .to_owned(),
            );
        }
    } else if args.has("colors")
        || args.has("min_area")
        || args.has("simplify")
        || args.has("max_regions")
    {
        warnings.push(
            "colors, min_area, simplify and max_regions only apply to style \"flat\" and were ignored"
                .to_owned(),
        );
    }

    let (doc_width, doc_height) = {
        let entry = ctx.doc(&document_id)?;
        let (width, height) = entry.doc.dimensions();
        let target = layer_id.unwrap_or(entry.doc.active_layer());
        let layer = entry.doc.layer(target).ok_or_else(|| {
            ToolError::not_found(
                "layer_id",
                format!("layer {target} does not exist in document {document_id}"),
            )
            .with_hint("pass a raster layer id, or create one with add_layer first")
        })?;
        if layer.is_mask() || layer.is_group() || layer.is_image() {
            return Err(ToolError::invalid(
                "layer_id",
                "trace_reference paints a raster pixel layer; pass a pixel layer id (not a mask, \
                 group or image layer)",
            ));
        }
        if style == "flat"
            && u64::from(width) * u64::from(height) > crate::documents::MAX_SOLID_BACKGROUND_PIXELS
        {
            return Err(ToolError::new(
                crate::error::RESOURCE_LIMIT,
                format!(
                    "flat tracing fills one region at a time with a global bucket scan; the \
                     document is {width}x{height} pixels and the kernel bucket budget is 4096x4096"
                ),
            )
            .with_hint("use a canvas of at most 4096x4096 pixels, or style \"strokes\""));
        }
        (width, height)
    };

    let template: Option<BrushDefinition> = if style == "strokes" {
        let catalog = BrushCatalog::default();
        let preset = catalog.preset(&brush).ok_or_else(|| {
            ToolError::invalid("brush", format!("unknown preset {brush:?}")).with_details(json!({
                "accepted": catalog.ids(),
            }))
        })?;
        Some(preset.settings().definition())
    } else {
        None
    };

    ctx.checkpoint("trace_reference was cancelled before reading the reference")?;
    let storage = Arc::clone(ctx.docs.storage());
    let reference = open_reference(&path, ctx.cancel, storage)?;
    let (ref_width, ref_height) = reference.dimensions();
    let (work_width, work_height) = working_size(doc_width, doc_height, resolution);
    let raster = rasterize(&reference, work_width, work_height, ctx.cancel)?;
    drop(reference);

    let cancel = ctx.cancel;
    let progress = ctx.progress;
    let entry = ctx.doc_mut(&document_id)?;
    entry.activate_layer(layer_id)?;
    let active_layer = entry.doc.active_layer();

    let summary = match style.as_str() {
        "flat" => {
            let options = FlatOptions {
                colors,
                min_area,
                simplify,
                max_regions,
            };
            let report = paint_flat(
                &mut entry.doc,
                doc_width,
                doc_height,
                &raster,
                &options,
                cancel,
                progress,
            )?;
            if report.dropped_limit > 0 {
                warnings.push(format!(
                    "{} region(s) beyond max_regions were not painted; raise max_regions to include them",
                    report.dropped_limit
                ));
            }
            if report.dropped_small > 0 {
                warnings.push(format!(
                    "{} region(s) smaller than min_area were left unpainted; they keep the colour painted beneath them",
                    report.dropped_small
                ));
            }
            if report.painted > 1 {
                warnings.push(
                    "each painted region records one selection step and one fill step in history"
                        .to_owned(),
                );
            }
            let shares: Vec<Value> = report
                .palette
                .iter()
                .enumerate()
                .map(|(index, (color, share))| {
                    json!({ "index": index, "color": hex(*color), "share": share })
                })
                .collect();
            json!({
                "ok": true,
                "document_id": document_id,
                "layer_id": active_layer,
                "style": "flat",
                "reference": { "path": path, "width": ref_width, "height": ref_height },
                "working": { "width": raster.width, "height": raster.height, "resolution": resolution },
                "palette": shares,
                "regions": {
                    "found": report.found,
                    "painted": report.painted,
                    "dropped_small": report.dropped_small,
                    "dropped_limit": report.dropped_limit,
                    "points_total": report.points_total,
                },
                "selection_restored": report.selection_restored,
                "revision": entry.doc.revision(),
                "history": history_json(&entry.doc),
                "warnings": warnings,
                "persisted": false,
            })
        }
        _ => {
            let template = template.expect("strokes template");
            let options = StrokeOptions {
                stroke_count,
                max_size,
            };
            let report = paint_strokes(
                &mut entry.doc,
                doc_width,
                doc_height,
                &raster,
                &template,
                &options,
                cancel,
                progress,
            )?;
            warnings.push(
                "each stroke is one history command; the oldest strokes are trimmed once the history limit is reached"
                    .to_owned(),
            );
            let passes: Vec<Value> = report
                .passes
                .iter()
                .map(|pass| json!({ "size": pass.size, "cells": pass.cells, "drawn": pass.drawn }))
                .collect();
            json!({
                "ok": true,
                "document_id": document_id,
                "layer_id": active_layer,
                "style": "strokes",
                "reference": { "path": path, "width": ref_width, "height": ref_height },
                "working": { "width": raster.width, "height": raster.height, "resolution": resolution },
                "brush": brush,
                "passes": passes,
                "strokes": {
                    "requested": report.requested,
                    "attempted": report.attempted,
                    "drawn": report.drawn,
                },
                "revision": entry.doc.revision(),
                "history": history_json(&entry.doc),
                "warnings": warnings,
                "persisted": false,
            })
        }
    };
    Ok(summary)
}

fn history_json(doc: &Document) -> Value {
    let (undo, redo) = doc.history_depth();
    json!({ "undo": undo, "redo": redo, "bytes": doc.history_bytes() })
}
