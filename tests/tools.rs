//! Contract tests for the tool layer: validation, error codes and durability.
//!
//! These run against the real kernel, so they also keep the feasibility claims
//! honest: if a kernel API changes shape, this file stops compiling.

use mcp_server_for_drawverse::{Bridge, Limits};
use serde_json::{json, Value};

fn bridge() -> Bridge {
    Bridge::new(Limits::default())
}

fn ok(bridge: &mut Bridge, name: &str, args: Value) -> Value {
    bridge
        .call_tool(name, Some(&args))
        .unwrap_or_else(|error| panic!("{name} failed: {error}"))
}

fn err(bridge: &mut Bridge, name: &str, args: Value) -> Value {
    match bridge.call_tool(name, Some(&args)) {
        Ok(value) => panic!("{name} unexpectedly succeeded: {value}"),
        Err(error) => error.to_json(),
    }
}

#[test]
fn every_tool_is_registered_with_a_schema() {
    let bridge = bridge();
    let listed = bridge.list_tools();
    let tools = listed["tools"].as_array().expect("tools array");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    for expected in [
        "create_document",
        "add_layer",
        "set_blend",
        "load_brush",
        "stroke",
        "fill",
        "selection_rectangle",
        "selection_ellipse",
        "selection_lasso",
        "selection_wand",
        "transform",
        "liquify",
        "export",
    ] {
        assert!(names.contains(&expected), "missing tool {expected}");
    }
    for tool in tools {
        let schema = &tool["inputSchema"];
        assert_eq!(
            schema["type"], "object",
            "{} must expose an object schema",
            tool["name"]
        );
        assert!(schema["properties"].is_object());
        assert_eq!(schema["additionalProperties"], false);
    }
}

#[test]
fn create_document_validates_canvas_and_reports_metadata() {
    let mut bridge = bridge();
    let error = err(
        &mut bridge,
        "create_document",
        json!({ "width": 0, "height": 8 }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "width");

    let error = err(
        &mut bridge,
        "create_document",
        json!({ "width": 20000, "height": 8 }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");

    let error = err(
        &mut bridge,
        "create_document",
        json!({ "width": 8, "height": 8, "widht": 3 }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT", "typos must be rejected");

    let created = ok(
        &mut bridge,
        "create_document",
        json!({
            "width": 64, "height": 32, "background": "#102030FF", "resolution": { "x": 144, "y": 144 }
        }),
    );
    assert_eq!(created["width"], 64);
    assert_eq!(created["resolution"]["persisted"], false);
    assert!(created["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w.as_str().unwrap_or_default().contains("metadata only")));
}

#[test]
fn blend_modes_follow_the_abi_table() {
    let mut bridge = bridge();
    let doc = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 32, "height": 32 }),
    );
    let id = doc["document_id"].as_str().unwrap();

    let layer = ok(
        &mut bridge,
        "add_layer",
        json!({
            "document_id": id, "name": "a", "blend": "soft-light"
        }),
    );
    assert_eq!(layer["blend_id"], 13);
    assert_eq!(layer["blend"], "soft-light");
    let layer_id = layer["layer_id"].clone();

    let updated = ok(
        &mut bridge,
        "set_blend",
        json!({
            "document_id": id, "layer_id": layer_id, "blend": 26
        }),
    );
    assert_eq!(updated["blend"], "luminosity");

    let error = err(
        &mut bridge,
        "set_blend",
        json!({
            "document_id": id, "layer_id": layer_id, "blend": 99
        }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");

    let error = err(
        &mut bridge,
        "add_layer",
        json!({ "document_id": id, "blend": 27 }),
    );
    assert_eq!(error["code"], "UNSUPPORTED", "PassThrough is group-only");
}

#[test]
fn stroke_rejects_empty_and_unknown_fields() {
    let mut bridge = bridge();
    let doc = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 32, "height": 32 }),
    );
    let id = doc["document_id"].as_str().unwrap();
    let brush = ok(&mut bridge, "load_brush", json!({ "preset": "round-fine" }));
    let brush_id = brush["brush_id"].as_str().unwrap();

    let error = err(
        &mut bridge,
        "stroke",
        json!({
            "document_id": id, "brush_id": brush_id, "points": []
        }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");

    let error = err(
        &mut bridge,
        "stroke",
        json!({
            "document_id": id, "brush_id": brush_id,
            "points": [{ "x": 1, "y": 1, "presure": 0.5 }]
        }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");

    let error = err(
        &mut bridge,
        "stroke",
        json!({
            "document_id": "doc-404", "brush_id": brush_id, "points": [{ "x": 1, "y": 1 }]
        }),
    );
    assert_eq!(error["code"], "NOT_FOUND");
}

#[test]
fn unknown_tool_and_bad_arguments_are_reported_not_panicked() {
    let mut bridge = bridge();
    let error = err(&mut bridge, "paint_everything", json!({}));
    assert_eq!(error["code"], "NOT_FOUND");

    let error = err(&mut bridge, "create_document", json!({ "width": 8 }));
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "height");
}

#[test]
fn export_writes_verified_files_and_creates_directories() {
    let mut bridge = bridge();
    let doc = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 96, "height": 96 }),
    );
    let id = doc["document_id"].as_str().unwrap().to_owned();
    let layer = ok(
        &mut bridge,
        "add_layer",
        json!({ "document_id": id, "name": "ink" }),
    );
    let layer_id = layer["layer_id"].as_u64().unwrap();
    let brush = ok(&mut bridge, "load_brush", json!({ "preset": "round-wide" }));
    let brush_id = brush["brush_id"].as_str().unwrap().to_owned();

    ok(
        &mut bridge,
        "stroke",
        json!({
            "document_id": id, "brush_id": brush_id, "layer_id": layer_id,
            "points": [
                { "x": 10.0, "y": 10.0, "pressure": 1.0 },
                { "x": 80.0, "y": 80.0, "pressure": 1.0 }
            ]
        }),
    );

    let dir = tempfile::tempdir().expect("temp dir");
    for (format, name) in [
        ("png", "a.png"),
        ("jpeg", "a.jpg"),
        ("webp", "a.webp"),
        ("ora", "a.ora"),
    ] {
        let path = dir.path().join("nested").join(name);
        let result = ok(
            &mut bridge,
            "export",
            json!({
                "document_id": id, "format": format, "path": path.display().to_string()
            }),
        );
        assert_eq!(result["ok"], true);
        assert_eq!(result["format"], format);
        assert!(
            result["bytes"].as_u64().unwrap() > 0,
            "{format} export is empty"
        );
        assert!(path.is_file(), "{format} export missing on disk");
    }

    let error = err(
        &mut bridge,
        "export",
        json!({
            "document_id": id, "format": "gif", "path": dir.path().join("x.gif").display().to_string()
        }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");

    let error = err(
        &mut bridge,
        "export",
        json!({
            "document_id": id, "format": "png", "path": dir.path().display().to_string()
        }),
    );
    assert_eq!(
        error["code"], "INVALID_ARGUMENT",
        "a directory is not a file target"
    );
}

#[test]
fn export_root_sandbox_blocks_escapes() {
    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path().join("exports");
    std::fs::create_dir_all(&root).unwrap();
    let mut bridge = Bridge::new(Limits {
        export_root: Some(root.clone()),
        ..Limits::default()
    });

    let doc = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 16, "height": 16 }),
    );
    let id = doc["document_id"].as_str().unwrap();

    let inside = ok(
        &mut bridge,
        "export",
        json!({
            "document_id": id, "format": "png", "path": "ok.png"
        }),
    );
    assert!(inside["path"].as_str().unwrap().contains("exports"));

    let error = err(
        &mut bridge,
        "export",
        json!({
            "document_id": id, "format": "png", "path": "../escape.png"
        }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert!(error["message"].as_str().unwrap().contains("export-root"));
}

#[test]
fn selection_fill_transform_and_liquify_round_trip() {
    let mut bridge = bridge();
    let doc = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 128, "height": 128 }),
    );
    let id = doc["document_id"].as_str().unwrap().to_owned();
    let layer = ok(
        &mut bridge,
        "add_layer",
        json!({ "document_id": id, "name": "ink" }),
    );
    let layer_id = layer["layer_id"].as_u64().unwrap();

    ok(
        &mut bridge,
        "selection_rectangle",
        json!({
            "document_id": id, "x": 8.0, "y": 8.0, "width": 64.0, "height": 40.0
        }),
    );
    ok(
        &mut bridge,
        "selection_lasso",
        json!({
            "document_id": id, "operation": "add",
            "points": [[80.0, 80.0], [120.0, 80.0], [100.0, 120.0]]
        }),
    );
    let wand = ok(
        &mut bridge,
        "selection_wand",
        json!({
            "document_id": id, "x": 4, "y": 4, "tolerance": 32, "sample_size": 3
        }),
    );
    assert_eq!(wand["selection"]["enabled"], true);

    let filled = ok(
        &mut bridge,
        "fill",
        json!({
            "document_id": id, "layer_id": layer_id, "color": "#22C55EFF",
            "selection": { "kind": "ellipse", "x": 4.0, "y": 4.0, "width": 60.0, "height": 60.0 }
        }),
    );
    assert_eq!(filled["mode"], "selection");

    let transformed = ok(
        &mut bridge,
        "transform",
        json!({
            "document_id": id, "layer_id": layer_id,
            "matrix": { "a": 1.0, "b": 0.0, "c": 4.0, "d": 0.0, "e": 1.0, "f": 4.0 }
        }),
    );
    assert_eq!(transformed["ok"], true);

    let liquified = ok(
        &mut bridge,
        "liquify",
        json!({
            "document_id": id, "layer_id": layer_id, "tool": "twirl",
            "center": { "x": 64.0, "y": 64.0 }, "radius": 40.0, "strength": 0.4
        }),
    );
    assert_eq!(liquified["ok"], true);

    let info = ok(&mut bridge, "document_info", json!({ "document_id": id }));
    assert_eq!(info["width"], 128);
    assert!(info["history"]["undo"].as_u64().unwrap() >= 3);
    assert!(info["layers"].as_array().unwrap().len() >= 2);
}

#[test]
fn open_and_close_document_round_trip() {
    let mut bridge = bridge();
    let doc = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 120, "height": 80 }),
    );
    let id = doc["document_id"].as_str().unwrap().to_owned();
    let brush = ok(
        &mut bridge,
        "load_brush",
        json!({ "preset": "round-pressure" }),
    );
    let brush_id = brush["brush_id"].as_str().unwrap().to_owned();
    ok(
        &mut bridge,
        "stroke",
        json!({
            "document_id": id, "brush_id": brush_id,
            "points": [{ "x": 10.0, "y": 10.0 }, { "x": 100.0, "y": 70.0 }]
        }),
    );

    let dir = tempfile::tempdir().expect("temp dir");
    let png = dir.path().join("round-trip.png");
    ok(
        &mut bridge,
        "export",
        json!({
            "document_id": id, "format": "png", "path": png.display().to_string()
        }),
    );

    let closed = ok(&mut bridge, "close_document", json!({ "document_id": id }));
    assert_eq!(closed["freed"]["width"], 120);
    assert_eq!(closed["freed"]["height"], 80);
    assert!(closed["freed"]["tiles"].as_u64().unwrap() > 0);
    assert_eq!(closed["open_documents"], 0);

    // The id is gone, not recycled.
    let error = err(&mut bridge, "document_info", json!({ "document_id": id }));
    assert_eq!(error["code"], "NOT_FOUND");
    let error = err(&mut bridge, "close_document", json!({ "document_id": id }));
    assert_eq!(error["code"], "NOT_FOUND");

    // Re-import the exported file and keep painting on it.
    let reopened = ok(
        &mut bridge,
        "open_document",
        json!({ "path": png.display().to_string() }),
    );
    assert_eq!(reopened["format"], "png");
    assert_eq!(reopened["width"], 120);
    assert_eq!(reopened["height"], 80);
    assert_eq!(reopened["layers"], 1);
    let new_id = reopened["document_id"].as_str().unwrap().to_owned();
    assert_ne!(new_id, id, "a reopened document must get a fresh id");

    let painted = ok(
        &mut bridge,
        "stroke",
        json!({
            "document_id": new_id, "brush_id": brush_id,
            "points": [{ "x": 5.0, "y": 60.0 }, { "x": 115.0, "y": 20.0 }]
        }),
    );
    assert_eq!(painted["changed"], true);
}

#[test]
fn document_limit_is_enforced_and_recoverable() {
    let mut bridge = Bridge::new(Limits {
        max_documents: 2,
        ..Limits::default()
    });
    let first = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 16, "height": 16 }),
    );
    ok(
        &mut bridge,
        "create_document",
        json!({ "width": 16, "height": 16 }),
    );
    let error = err(
        &mut bridge,
        "create_document",
        json!({ "width": 16, "height": 16 }),
    );
    assert_eq!(error["code"], "RESOURCE_LIMIT");
    assert!(error["hint"].as_str().unwrap().contains("close_document"));

    let first_id = first["document_id"].as_str().unwrap().to_owned();
    ok(
        &mut bridge,
        "close_document",
        json!({ "document_id": first_id }),
    );
    let recovered = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 16, "height": 16 }),
    );
    assert_eq!(recovered["ok"], true);
}
