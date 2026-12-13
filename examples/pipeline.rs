//! Minimal end-to-end demo: `create_document` → `load_brush` → `stroke` → `export`.
//!
//! It drives `Bridge::call_tool`, i.e. the exact same entry point the stdio MCP
//! server uses, and then re-decodes the produced PNG to prove it contains paint.
//!
//! Run with: `cargo run --example pipeline`
//!
//! Output goes to `../out/`, i.e. outside this crate, so the source tree stays clean.
//!
//! Output goes to `../out/`, i.e. outside this crate, so the source tree stays clean.

use mcp_server_for_drawverse::{Bridge, Limits};
use serde_json::{json, Value};
use std::path::PathBuf;

fn main() {
    let mut bridge = Bridge::new(Limits::default());
    let out_dir = PathBuf::from("../out");
    std::fs::create_dir_all(&out_dir).expect("create ../out");

    // 1. Canvas.
    let created = call(
        &mut bridge,
        "create_document",
        json!({
            "width": 512,
            "height": 512,
            "background": "#FFFFFFFF",
            "resolution": 300
        }),
    );
    let document_id = created["document_id"]
        .as_str()
        .expect("document id")
        .to_owned();

    // 2. A paint layer with a real blend mode, plus a mask to prove the flag works.
    let layer = call(
        &mut bridge,
        "add_layer",
        json!({
            "document_id": document_id,
            "name": "ink",
            "blend": "multiply",
            "mask": true
        }),
    );
    let layer_id = layer["layer_id"].as_u64().expect("layer id");

    // 3. Brush from the kernel's built-in catalog.
    let brush = call(
        &mut bridge,
        "load_brush",
        json!({ "preset": "round-pressure" }),
    );
    let brush_id = brush["brush_id"].as_str().expect("brush id").to_owned();

    // 4. A pressure-modulated stroke. This is the whole point: a coordinate
    //    sequence with pressure, not a live device event stream.
    let stroke = call(
        &mut bridge,
        "stroke",
        json!({
            "document_id": document_id,
            "brush_id": brush_id,
            "layer_id": layer_id,
            "opacity": 1.0,
            "color": "#0F172AFF",
            "points": [
                { "x": 64.0,  "y": 448.0, "pressure": 0.10 },
                { "x": 150.0, "y": 300.0, "pressure": 0.45 },
                { "x": 250.0, "y": 380.0, "pressure": 0.95 },
                { "x": 340.0, "y": 180.0, "pressure": 0.70 },
                { "x": 448.0, "y": 96.0,  "pressure": 0.20 }
            ]
        }),
    );

    // 5. Selection geometry + masked fill.
    call(
        &mut bridge,
        "selection_ellipse",
        json!({
            "document_id": document_id,
            "x": 300.0, "y": 300.0, "width": 160.0, "height": 160.0,
            "feather": 2.0
        }),
    );
    call(
        &mut bridge,
        "fill",
        json!({
            "document_id": document_id,
            "layer_id": layer_id,
            "color": "#F9731666",
            "selection": {
                "kind": "rectangle",
                "x": 300.0, "y": 300.0, "width": 160.0, "height": 160.0
            }
        }),
    );
    call(
        &mut bridge,
        "selection_clear",
        json!({ "document_id": document_id }),
    );

    // 6. A small affine transform and one liquify dab, both on the ink layer.
    call(
        &mut bridge,
        "transform",
        json!({
            "document_id": document_id,
            "layer_id": layer_id,
            "matrix": { "a": 0.92, "b": 0.0, "c": 16.0, "d": 0.0, "e": 0.92, "f": 12.0 }
        }),
    );
    call(
        &mut bridge,
        "liquify",
        json!({
            "document_id": document_id,
            "layer_id": layer_id,
            "tool": "push",
            "center": { "x": 256.0, "y": 256.0 },
            "displacement": { "dx": 24.0, "dy": -12.0 },
            "radius": 120.0,
            "strength": 0.6
        }),
    );

    // 7. Export + verify.
    let png_path = out_dir.join("pipeline.png");
    let exported = call(
        &mut bridge,
        "export",
        json!({
            "document_id": document_id,
            "format": "png",
            "path": png_path.display().to_string(),
            "max_attempts": 3
        }),
    );
    call(
        &mut bridge,
        "export",
        json!({
            "document_id": document_id,
            "format": "ora",
            "path": out_dir.join("pipeline.ora").display().to_string()
        }),
    );

    let decoded = image::open(&png_path)
        .expect("decode exported png")
        .to_rgba8();
    let painted = decoded
        .pixels()
        .filter(|pixel| pixel[0] != 255 || pixel[1] != 255 || pixel[2] != 255)
        .count();

    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "ok": painted > 0 && decoded.width() == 512 && decoded.height() == 512,
            "png": png_path.display().to_string(),
            "png_bytes": std::fs::metadata(&png_path).map(|m| m.len()).unwrap_or(0),
            "png_size": [decoded.width(), decoded.height()],
            "non_white_pixels": painted,
            "stroke_changed": stroke["changed"],
            "export": exported,
            "kernel_abi": mcp_server_for_drawverse::kernel_abi(),
        }))
        .unwrap()
    );

    assert!(painted > 0, "exported PNG contains no paint");
}

fn call(bridge: &mut Bridge, name: &str, arguments: Value) -> Value {
    match bridge.call_tool(name, Some(&arguments)) {
        Ok(value) => value,
        Err(error) => {
            eprintln!(
                "tool {name} failed: {}",
                serde_json::to_string(&error.to_json()).unwrap()
            );
            std::process::exit(1);
        }
    }
}
