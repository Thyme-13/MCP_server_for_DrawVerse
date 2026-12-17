//! Contract tests for the tool layer: validation, error codes and durability.
//!
//! These run against the real kernel, so they also keep the feasibility claims
//! honest: if a kernel API changes shape, this file stops compiling.

use mcp_server_for_drawverse::{Bridge, CancellationToken, Limits, ProgressSink};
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
        "remove_layer",
        "duplicate_layer",
        "reorder_layer",
        "set_layer",
        "merge_down",
        "add_mask",
        "set_mask_linked",
        "load_brush",
        "stroke",
        "fill",
        "selection_rectangle",
        "selection_ellipse",
        "selection_lasso",
        "selection_wand",
        "transform",
        "liquify",
        "preview",
        "layer_preview",
        "analyze_reference",
        "trace_reference",
        "undo",
        "redo",
        "select_history",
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

fn export_to(bridge: &mut Bridge, document_id: &str, path: &std::path::Path) -> Vec<u8> {
    ok(
        bridge,
        "export",
        json!({
            "document_id": document_id, "format": "png", "path": path.display().to_string()
        }),
    );
    std::fs::read(path).expect("read exported png")
}

#[test]
fn undo_restores_pixels_and_redo_replays_them() {
    let mut bridge = bridge();
    let dir = tempfile::tempdir().expect("temp dir");

    let doc = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 128, "height": 128 }),
    );
    let id = doc["document_id"].as_str().unwrap().to_owned();
    let baseline = export_to(&mut bridge, &id, &dir.path().join("baseline.png"));

    let brush = ok(
        &mut bridge,
        "load_brush",
        json!({ "preset": "round-pressure" }),
    );
    let brush_id = brush["brush_id"].as_str().unwrap().to_owned();
    let painted = ok(
        &mut bridge,
        "stroke",
        json!({
            "document_id": id, "brush_id": brush_id,
            "points": [
                { "x": 12.0, "y": 12.0, "pressure": 0.2 },
                { "x": 64.0, "y": 64.0, "pressure": 0.9 },
                { "x": 116.0, "y": 20.0, "pressure": 0.5 }
            ]
        }),
    );
    assert_eq!(painted["changed"], true);
    let with_ink = export_to(&mut bridge, &id, &dir.path().join("with-ink.png"));
    assert_ne!(with_ink, baseline, "the stroke must change pixels");

    let undone = ok(&mut bridge, "undo", json!({ "document_id": id }));
    assert_eq!(undone["ok"], true);
    assert_eq!(undone["direction"], "undo");
    assert_eq!(undone["applied"], 1);
    assert_eq!(undone["exhausted"], false);
    assert_eq!(undone["can_undo"], false, "only the stroke was recorded");
    assert_eq!(undone["can_redo"], true);
    assert_eq!(undone["history"]["undo"], 0);
    assert_eq!(undone["history"]["redo"], 1);
    // PAINT_HISTORY_BRUSH = 1 in ui/include/paint_api.h.
    assert_eq!(undone["actions"][0]["kind"], 1);
    assert_eq!(undone["actions"][0]["action"], "brush");

    let reverted = export_to(&mut bridge, &id, &dir.path().join("reverted.png"));
    assert_eq!(reverted, baseline, "undo must restore the exact pixels");

    let redone = ok(&mut bridge, "redo", json!({ "document_id": id }));
    assert_eq!(redone["direction"], "redo");
    assert_eq!(redone["applied"], 1);
    assert_eq!(redone["actions"][0]["kind"], 1);
    assert_eq!(redone["can_redo"], false);

    let replayed = export_to(&mut bridge, &id, &dir.path().join("replayed.png"));
    assert_eq!(replayed, with_ink, "redo must replay the exact pixels");

    // Nothing left to redo: reported, not an error.
    let nothing = ok(&mut bridge, "redo", json!({ "document_id": id }));
    assert_eq!(nothing["applied"], 0);
    assert_eq!(nothing["exhausted"], true);
    assert_eq!(nothing["ok"], true);
}

#[test]
fn undo_steps_are_bounded_and_new_edits_drop_redo() {
    let mut bridge = bridge();
    let doc = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 32, "height": 32 }),
    );
    let id = doc["document_id"].as_str().unwrap().to_owned();
    let layer = ok(
        &mut bridge,
        "add_layer",
        json!({ "document_id": id, "name": "ink" }),
    );
    let layer_id = layer["layer_id"].as_u64().unwrap();

    for mode in ["multiply", "screen", "overlay"] {
        ok(
            &mut bridge,
            "set_blend",
            json!({ "document_id": id, "layer_id": layer_id, "blend": mode }),
        );
    }

    let depth = ok(&mut bridge, "document_info", json!({ "document_id": id }))["history"]["undo"]
        .as_u64()
        .unwrap();
    assert!(depth >= 4, "add_layer plus three blend changes: {depth}");

    let swept = ok(
        &mut bridge,
        "undo",
        json!({ "document_id": id, "steps": 1000 }),
    );
    assert_eq!(swept["applied"], depth, "must stop at the oldest entry");
    assert_eq!(swept["exhausted"], true);
    assert_eq!(swept["can_undo"], false);
    assert_eq!(swept["actions"].as_array().unwrap().len(), depth as usize);
    // PAINT_HISTORY_LAYER_BLEND = 10.
    assert_eq!(swept["actions"][0]["kind"], 10);

    let partial = ok(
        &mut bridge,
        "redo",
        json!({ "document_id": id, "steps": 2 }),
    );
    assert_eq!(partial["applied"], 2);
    assert_eq!(partial["exhausted"], false);

    ok(
        &mut bridge,
        "set_blend",
        json!({ "document_id": id, "layer_id": layer_id, "blend": "darken" }),
    );
    let discarded = ok(&mut bridge, "redo", json!({ "document_id": id }));
    assert_eq!(discarded["applied"], 0);
    assert_eq!(discarded["can_redo"], false);
}

#[test]
fn undo_and_redo_validate_arguments() {
    let mut bridge = bridge();
    let doc = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 8, "height": 8 }),
    );
    let id = doc["document_id"].as_str().unwrap();

    let error = err(&mut bridge, "undo", json!({ "document_id": "doc-999" }));
    assert_eq!(error["code"], "NOT_FOUND");

    let error = err(
        &mut bridge,
        "undo",
        json!({ "document_id": id, "steps": 0 }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "steps");

    let error = err(
        &mut bridge,
        "redo",
        json!({ "document_id": id, "steps": 1001 }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "steps");

    let error = err(
        &mut bridge,
        "redo",
        json!({ "document_id": id, "count": 2 }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "count");

    // A fresh document has nothing to move through, and says so.
    let fresh = ok(&mut bridge, "undo", json!({ "document_id": id }));
    assert_eq!(fresh["applied"], 0);
    assert_eq!(fresh["exhausted"], true);
}

/// Cancels the call as soon as the tool reports `at` units of progress, which
/// makes "cancel mid-way" deterministic instead of a sleep race.
struct CancelAfter {
    token: CancellationToken,
    at: u64,
    seen: std::sync::Mutex<Vec<(u64, Option<u64>)>>,
}

impl ProgressSink for CancelAfter {
    fn report(&self, done: u64, total: Option<u64>, _message: &str) {
        self.seen.lock().unwrap().push((done, total));
        if done >= self.at {
            self.token.cancel();
        }
    }
}

#[test]
fn cancelled_stroke_rolls_back_without_touching_pixels() {
    let mut bridge = bridge();
    let dir = tempfile::tempdir().expect("temp dir");
    let doc = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 256, "height": 256 }),
    );
    let id = doc["document_id"].as_str().unwrap().to_owned();
    let baseline = export_to(&mut bridge, &id, &dir.path().join("baseline.png"));
    let brush = ok(
        &mut bridge,
        "load_brush",
        json!({ "preset": "round-pressure" }),
    );
    let brush_id = brush["brush_id"].as_str().unwrap().to_owned();

    let points: Vec<Value> = (0..400)
        .map(|i| {
            let t = f64::from(i) / 399.0;
            json!({ "x": 8.0 + 240.0 * t, "y": 128.0 + 90.0 * (t * 9.0).sin(), "pressure": 0.5 })
        })
        .collect();

    let token = CancellationToken::default();
    let sink = CancelAfter {
        token: token.clone(),
        at: 128,
        seen: std::sync::Mutex::new(Vec::new()),
    };
    let error = bridge
        .call_tool_with(
            "stroke",
            Some(&json!({ "document_id": id, "brush_id": brush_id, "points": points })),
            &token,
            &sink,
        )
        .expect_err("a cancelled stroke must not report success");
    assert_eq!(error.code, "CANCELLED");

    let seen = sink.seen.lock().unwrap().clone();
    assert!(!seen.is_empty(), "the tool must report progress");
    assert!(
        seen.iter()
            .all(|(done, total)| *total == Some(400) && *done <= 400),
        "progress stays inside the declared total: {seen:?}"
    );
    assert!(
        seen.windows(2).all(|pair| pair[0].0 <= pair[1].0),
        "progress never goes backwards: {seen:?}"
    );

    // Rollback: same pixels, no history entry, revision unchanged.
    let after = export_to(&mut bridge, &id, &dir.path().join("after-cancel.png"));
    assert_eq!(
        after, baseline,
        "a cancelled stroke must restore every tile"
    );
    let info = ok(&mut bridge, "document_info", json!({ "document_id": id }));
    assert_eq!(info["history"]["undo"], 0);
}

#[test]
fn preview_returns_a_png_image_block_without_touching_the_document() {
    let mut bridge = bridge();
    let doc = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 200, "height": 100 }),
    );
    let id = doc["document_id"].as_str().unwrap().to_owned();
    let brush = ok(&mut bridge, "load_brush", json!({ "preset": "round-wide" }));
    let brush_id = brush["brush_id"].as_str().unwrap().to_owned();
    ok(
        &mut bridge,
        "stroke",
        json!({
            "document_id": id, "brush_id": brush_id,
            "points": [{ "x": 10.0, "y": 50.0 }, { "x": 190.0, "y": 50.0 }]
        }),
    );
    let before = ok(&mut bridge, "document_info", json!({ "document_id": id }))["revision"].clone();

    let preview = ok(
        &mut bridge,
        "preview",
        json!({ "document_id": id, "max_width": 64, "max_height": 64 }),
    );
    assert_eq!(preview["ok"], true);
    assert_eq!(preview["width"], 64);
    assert_eq!(preview["height"], 32, "aspect ratio is preserved");
    assert_eq!(preview["source_width"], 200);
    assert_eq!(preview["mime_type"], "image/png");
    assert!(preview["bytes"].as_u64().unwrap() > 0);
    // A PNG always starts with the same 8-byte signature; base64 of it is fixed.
    let data = preview["image"]["data"].as_str().unwrap();
    assert!(
        data.starts_with("iVBORw0KGgo"),
        "image block must carry PNG data, got {:?}",
        &data[..data.len().min(12)]
    );
    assert!(preview["non_transparent_pixels"].as_u64().unwrap() > 0);

    let after = ok(&mut bridge, "document_info", json!({ "document_id": id }))["revision"].clone();
    assert_eq!(
        after, before,
        "preview reads a snapshot and must not mutate"
    );
}

#[test]
fn preview_never_upscales_and_rejects_bad_bounds() {
    let mut bridge = bridge();
    let doc = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 32, "height": 16 }),
    );
    let id = doc["document_id"].as_str().unwrap();

    let small = ok(
        &mut bridge,
        "preview",
        json!({ "document_id": id, "max_width": 512, "max_height": 512 }),
    );
    assert_eq!(small["width"], 32, "document is smaller than the bound");
    assert_eq!(small["scale"], 1.0);

    let error = err(
        &mut bridge,
        "preview",
        json!({ "document_id": id, "max_width": 4 }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "max_width");
}

#[test]
fn scratch_space_is_configured_and_reported() {
    let dir = tempfile::tempdir().expect("temp dir");
    let scratch = dir.path().join("scratch");
    let mut bridge = Bridge::new(Limits {
        scratch_dir: Some(scratch.clone()),
        scratch_min_free_bytes: 64 * 1024 * 1024,
        ..Limits::default()
    });
    let doc = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 64, "height": 64 }),
    );
    let id = doc["document_id"].as_str().unwrap();
    let info = ok(&mut bridge, "document_info", json!({ "document_id": id }));
    // `inspect()` reports a canonicalised path: `\\?\C://...` on Windows (with
    // 8.3 short names expanded) and `/private/var/...` on macOS where /var is a
    // symlink. Canonicalise both sides so the assertion is about the location.
    std::fs::create_dir_all(&scratch).expect("create scratch dir");
    let reported = info["scratch"]["directory"].as_str().unwrap();
    assert_eq!(
        std::fs::canonicalize(reported).expect("canonicalise reported scratch"),
        std::fs::canonicalize(&scratch).expect("canonicalise expected scratch"),
        "reported scratch directory {reported} is not the configured one"
    );
    assert_eq!(info["scratch"]["min_free_bytes"], 64 * 1024 * 1024);
    assert!(
        info["scratch"]["available_bytes"].as_u64().unwrap_or(0) > 0,
        "the scratch space must report real free space: {}",
        info["scratch"]
    );
}

// --- 2026-12-15: stroke overrides, history ceiling, layer editing -----------

/// Non-white, non-transparent pixels in an exported PNG, and a crude ink sum
/// (255 - darkest channel) for comparing translucent deposits.
fn png_stats(bytes: &[u8]) -> (u64, u64) {
    let rgba = image::load_from_memory(bytes)
        .expect("decode exported png")
        .to_rgba8();
    let mut covered = 0u64;
    let mut darkness = 0u64;
    for pixel in rgba.pixels() {
        let [r, g, b, a] = pixel.0;
        if a == 0 {
            continue;
        }
        let darkest = r.min(g).min(b);
        if darkest < 250 {
            covered += 1;
            darkness += u64::from(255 - darkest);
        }
    }
    (covered, darkness)
}

fn canvas_160(bridge: &mut Bridge) -> String {
    ok(
        bridge,
        "create_document",
        json!({ "width": 160, "height": 160 }),
    )["document_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn paint_line(bridge: &mut Bridge, doc: &str, brush_id: &str, extra: Value) -> Value {
    let mut args = json!({
        "document_id": doc, "brush_id": brush_id,
        "points": [
            { "x": 20.0, "y": 80.0, "pressure": 1.0 },
            { "x": 140.0, "y": 80.0, "pressure": 1.0 }
        ]
    });
    for (key, value) in extra.as_object().expect("override object") {
        args[key] = value.clone();
    }
    ok(bridge, "stroke", args)
}

#[test]
fn stroke_size_and_spacing_override_the_loaded_brush() {
    let mut bridge = bridge();
    let dir = tempfile::tempdir().expect("temp dir");
    let fine = ok(&mut bridge, "load_brush", json!({ "preset": "round-fine" }));
    let fine_id = fine["brush_id"].as_str().unwrap().to_owned();
    let translucent = ok(
        &mut bridge,
        "load_brush",
        json!({ "preset": "round-translucent" }),
    );
    let translucent_id = translucent["brush_id"].as_str().unwrap().to_owned();

    let measure =
        |bridge: &mut Bridge, brush: &str, extra: Value, name: &str| -> (Value, u64, u64) {
            let doc = canvas_160(bridge);
            let response = paint_line(bridge, &doc, brush, extra);
            let bytes = export_to(bridge, &doc, &dir.path().join(format!("{name}.png")));
            let (covered, darkness) = png_stats(&bytes);
            ok(bridge, "close_document", json!({ "document_id": doc }));
            (response, covered, darkness)
        };

    let (default_resp, default_cover, _) = measure(&mut bridge, &fine_id, json!({}), "default");
    assert_eq!(default_resp["brush"]["diameter_px"], 6.0);
    let (small_resp, small_cover, _) =
        measure(&mut bridge, &fine_id, json!({ "size": 2 }), "small");
    assert_eq!(small_resp["brush"]["diameter_px"], 2.0);
    let (big_resp, big_cover, _) = measure(&mut bridge, &fine_id, json!({ "size": 48 }), "big");
    assert_eq!(big_resp["brush"]["diameter_px"], 48.0);
    assert!(
        small_cover < default_cover,
        "size 2 covered {small_cover}, preset 6 px covered {default_cover}"
    );
    assert!(
        big_cover > default_cover * 4,
        "size 48 covered {big_cover}, preset 6 px covered {default_cover}"
    );

    // Per call: the loaded brush keeps its own diameter afterwards.
    let (after_resp, _, _) = measure(&mut bridge, &fine_id, json!({}), "after");
    assert_eq!(after_resp["brush"]["diameter_px"], 6.0);

    let (tight_resp, tight_cover, tight_dark) = measure(
        &mut bridge,
        &translucent_id,
        json!({ "size": 48, "spacing": 0.02 }),
        "tight",
    );
    assert_eq!(tight_resp["brush"]["spacing"], 0.02);
    let (loose_resp, loose_cover, loose_dark) = measure(
        &mut bridge,
        &translucent_id,
        json!({ "size": 48, "spacing": 0.5 }),
        "loose",
    );
    assert_eq!(loose_resp["brush"]["spacing"], 0.5);
    assert!(
        tight_cover > loose_cover,
        "spacing 0.02 must cover more of the line than spacing 0.5 ({tight_cover} vs {loose_cover})"
    );
    assert!(
        tight_dark > loose_dark,
        "spacing 0.02 must deposit more ink than spacing 0.5 ({tight_dark} vs {loose_dark})"
    );

    let doc = canvas_160(&mut bridge);
    for (label, extra, field, code) in [
        (
            "size too small",
            json!({ "size": 0.5 }),
            "size",
            "INVALID_ARGUMENT",
        ),
        (
            "size too large",
            json!({ "size": 2001 }),
            "size",
            "INVALID_ARGUMENT",
        ),
        (
            "spacing too small",
            json!({ "spacing": 0.001 }),
            "spacing",
            "INVALID_ARGUMENT",
        ),
        (
            "spacing too large",
            json!({ "spacing": 0.6 }),
            "spacing",
            "INVALID_ARGUMENT",
        ),
        ("typo", json!({ "sizee": 12 }), "sizee", "INVALID_ARGUMENT"),
        (
            "wrong type",
            json!({ "size": "big" }),
            "size",
            "INVALID_ARGUMENT",
        ),
    ] {
        let mut args = json!({
            "document_id": doc, "brush_id": fine_id,
            "points": [{ "x": 20.0, "y": 80.0 }]
        });
        for (key, value) in extra.as_object().unwrap() {
            args[key] = value.clone();
        }
        let error = err(&mut bridge, "stroke", args);
        assert_eq!(error["code"], code, "{label}: {error}");
        assert_eq!(error["field"], field, "{label}: {error}");
    }
}

#[test]
fn history_ceiling_is_configurable_per_document_and_by_server_default() {
    let mut plain = Bridge::new(Limits::default());
    let plain_doc = ok(
        &mut plain,
        "create_document",
        json!({ "width": 8, "height": 8 }),
    );
    assert_eq!(
        plain_doc["max_history_commands"], 100,
        "kernel DocumentOptions default"
    );

    let mut limited = Bridge::new(Limits {
        history_commands: Some(2),
        ..Limits::default()
    });
    let defaulted = ok(
        &mut limited,
        "create_document",
        json!({ "width": 16, "height": 16 }),
    );
    assert_eq!(defaulted["max_history_commands"], 2);
    let overridden = ok(
        &mut limited,
        "create_document",
        json!({ "width": 16, "height": 16, "max_history_commands": 7 }),
    );
    assert_eq!(
        overridden["max_history_commands"], 7,
        "the per-document argument beats the server default"
    );
    let info = ok(
        &mut limited,
        "document_info",
        json!({ "document_id": defaulted["document_id"] }),
    );
    assert_eq!(info["history"]["max_commands"], 2);

    let mut bridge = bridge();
    let doc = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 32, "height": 32, "max_history_commands": 3 }),
    );
    assert_eq!(doc["max_history_commands"], 3);
    let id = doc["document_id"].as_str().unwrap().to_owned();
    let layer = ok(
        &mut bridge,
        "add_layer",
        json!({ "document_id": id, "name": "ink" }),
    );
    let layer_id = layer["layer_id"].as_u64().unwrap();
    for mode in [
        "multiply",
        "screen",
        "overlay",
        "darken",
        "lighten",
        "color-dodge",
    ] {
        ok(
            &mut bridge,
            "set_blend",
            json!({ "document_id": id, "layer_id": layer_id, "blend": mode }),
        );
    }

    let info = ok(&mut bridge, "document_info", json!({ "document_id": id }));
    assert_eq!(info["history"]["max_commands"], 3);
    assert!(info["history"]["max_bytes"].as_u64().unwrap() > 0);
    assert_eq!(
        info["history"]["undo"], 3,
        "one add_layer plus six blends, trimmed to the ceiling of 3"
    );
    let undone = ok(
        &mut bridge,
        "undo",
        json!({ "document_id": id, "steps": 50 }),
    );
    assert_eq!(undone["applied"], 3);
    assert_eq!(undone["exhausted"], true);
    assert_eq!(undone["can_undo"], false);
    assert_eq!(undone["can_redo"], true);
    assert_eq!(undone["actions"].as_array().unwrap().len(), 3);
    // PAINT_HISTORY_LAYER_BLEND = 10: the three surviving entries are blends.
    assert_eq!(undone["actions"][0]["kind"], 10);
    let redone = ok(
        &mut bridge,
        "redo",
        json!({ "document_id": id, "steps": 3 }),
    );
    assert_eq!(redone["applied"], 3);
    ok(&mut bridge, "close_document", json!({ "document_id": id }));

    for value in [0, 1_000_001] {
        let error = err(
            &mut bridge,
            "create_document",
            json!({ "width": 8, "height": 8, "max_history_commands": value }),
        );
        assert_eq!(error["code"], "INVALID_ARGUMENT");
        assert_eq!(error["field"], "max_history_commands");
    }
}

fn layer_ids(bridge: &mut Bridge, doc: &str) -> Vec<u64> {
    ok(bridge, "document_info", json!({ "document_id": doc }))["layers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|layer| layer["layer_id"].as_u64().unwrap())
        .collect()
}

fn layer_of(info: &Value, id: u64) -> &Value {
    info["layers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|layer| layer["layer_id"] == id)
        .unwrap_or_else(|| panic!("layer {id} missing from {info}"))
}

#[test]
fn layer_editing_renames_duplicates_reorders_and_removes() {
    let mut bridge = bridge();
    let doc = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 64, "height": 64 }),
    );
    let id = doc["document_id"].as_str().unwrap().to_owned();
    let base = doc["active_layer_id"].as_u64().unwrap();
    let a = ok(
        &mut bridge,
        "add_layer",
        json!({ "document_id": id, "name": "a" }),
    )["layer_id"]
        .as_u64()
        .unwrap();
    let b = ok(
        &mut bridge,
        "add_layer",
        json!({ "document_id": id, "name": "b" }),
    )["layer_id"]
        .as_u64()
        .unwrap();
    assert_eq!(layer_ids(&mut bridge, &id), vec![base, a, b]);

    // set_layer: rename, hide and set opacity in one call.
    let edited = ok(
        &mut bridge,
        "set_layer",
        json!({
            "document_id": id, "layer_id": a, "name": "ink", "visible": false, "opacity": 0.25
        }),
    );
    assert_eq!(edited["layer"]["name"], "ink");
    assert_eq!(edited["layer"]["visible"], false);
    assert_eq!(edited["layer"]["opacity"], 0.25);
    let info = ok(&mut bridge, "document_info", json!({ "document_id": id }));
    let ink = layer_of(&info, a);
    assert_eq!(ink["name"], "ink");
    assert_eq!(ink["visible"], false);
    assert_eq!(ink["opacity"], 0.25);
    // A partial update leaves the other properties alone.
    let shown = ok(
        &mut bridge,
        "set_layer",
        json!({ "document_id": id, "layer_id": a, "visible": true }),
    );
    assert_eq!(shown["layer"]["visible"], true);
    assert_eq!(shown["layer"]["opacity"], 0.25);
    assert_eq!(shown["layer"]["name"], "ink");

    for (label, args, field) in [
        (
            "no fields",
            json!({ "document_id": id, "layer_id": a }),
            "arguments",
        ),
        (
            "opacity",
            json!({ "document_id": id, "layer_id": a, "opacity": 1.5 }),
            "opacity",
        ),
        (
            "visible",
            json!({ "document_id": id, "layer_id": a, "visible": "yes" }),
            "visible",
        ),
        (
            "blank name",
            json!({ "document_id": id, "layer_id": a, "name": "   " }),
            "name",
        ),
        (
            "typo",
            json!({ "document_id": id, "layer_id": a, "opactiy": 0.5 }),
            "opactiy",
        ),
    ] {
        let error = err(&mut bridge, "set_layer", args);
        assert_eq!(error["code"], "INVALID_ARGUMENT", "{label}: {error}");
        assert_eq!(error["field"], field, "{label}: {error}");
    }
    let error = err(
        &mut bridge,
        "set_layer",
        json!({ "document_id": id, "layer_id": 9999, "visible": true }),
    );
    assert_eq!(error["code"], "NOT_FOUND");
    assert_eq!(error["field"], "layer_id");

    // duplicate_layer: copy sits directly above the source and becomes active.
    let dup = ok(
        &mut bridge,
        "duplicate_layer",
        json!({ "document_id": id, "layer_id": b }),
    );
    let dup_id = dup["layer_id"].as_u64().unwrap();
    assert!(dup_id > b, "layer ids grow");
    assert_eq!(dup["source_layer_id"], b);
    assert_eq!(dup["active_layer_id"], dup_id);
    assert_ne!(
        dup["layer"]["name"], "b",
        "the kernel gives the copy its own name"
    );
    assert_eq!(
        layer_ids(&mut bridge, &id),
        vec![base, a, b, dup_id],
        "copy sits directly above the source"
    );
    let error = err(
        &mut bridge,
        "duplicate_layer",
        json!({ "document_id": id, "layer_id": 9999 }),
    );
    assert_eq!(error["code"], "NOT_FOUND");
    assert_eq!(error["field"], "layer_id");

    // reorder_layer on a fresh stack [base2, x, y].
    let doc2 = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 32, "height": 32 }),
    );
    let id2 = doc2["document_id"].as_str().unwrap().to_owned();
    let base2 = doc2["active_layer_id"].as_u64().unwrap();
    let x = ok(
        &mut bridge,
        "add_layer",
        json!({ "document_id": id2, "name": "x" }),
    )["layer_id"]
        .as_u64()
        .unwrap();
    let y = ok(
        &mut bridge,
        "add_layer",
        json!({ "document_id": id2, "name": "y" }),
    )["layer_id"]
        .as_u64()
        .unwrap();
    assert_eq!(layer_ids(&mut bridge, &id2), vec![base2, x, y]);

    let moved = ok(
        &mut bridge,
        "reorder_layer",
        json!({ "document_id": id2, "layer_id": x, "position": "top" }),
    );
    assert_eq!(moved["parent_layer_id"], 0);
    assert_eq!(layer_ids(&mut bridge, &id2), vec![base2, y, x]);
    ok(
        &mut bridge,
        "reorder_layer",
        json!({
            "document_id": id2, "layer_id": x, "position": "below", "target_layer_id": y
        }),
    );
    assert_eq!(layer_ids(&mut bridge, &id2), vec![base2, x, y]);
    ok(
        &mut bridge,
        "reorder_layer",
        json!({
            "document_id": id2, "layer_id": x, "position": "above", "target_layer_id": y
        }),
    );
    assert_eq!(layer_ids(&mut bridge, &id2), vec![base2, y, x]);

    for (label, args, code, field) in [
        (
            "missing target",
            json!({ "document_id": id2, "layer_id": x, "position": "above" }),
            "INVALID_ARGUMENT",
            "target_layer_id",
        ),
        (
            "top with target",
            json!({ "document_id": id2, "layer_id": x, "position": "top", "target_layer_id": y }),
            "INVALID_ARGUMENT",
            "target_layer_id",
        ),
        (
            "into raster",
            json!({ "document_id": id2, "layer_id": x, "position": "into", "target_layer_id": y }),
            "INVALID_ARGUMENT",
            "target_layer_id",
        ),
        (
            "unknown position",
            json!({ "document_id": id2, "layer_id": x, "position": "middle", "target_layer_id": y }),
            "INVALID_ARGUMENT",
            "position",
        ),
        (
            "missing target layer",
            json!({ "document_id": id2, "layer_id": x, "position": "above", "target_layer_id": 9999 }),
            "NOT_FOUND",
            "target_layer_id",
        ),
        (
            "missing layer",
            json!({ "document_id": id2, "layer_id": 9999, "position": "top" }),
            "NOT_FOUND",
            "layer_id",
        ),
    ] {
        let error = err(&mut bridge, "reorder_layer", args);
        assert_eq!(error["code"], code, "{label}: {error}");
        assert_eq!(error["field"], field, "{label}: {error}");
    }

    // remove_layer on a layer that owns a mask takes the mask with it, in one
    // undo step.
    let masked = ok(
        &mut bridge,
        "add_layer",
        json!({ "document_id": id2, "name": "m", "mask": true }),
    );
    let owner = masked["layer_id"].as_u64().unwrap();
    let mask = masked["mask_layer_id"].as_u64().unwrap();
    let removed = ok(
        &mut bridge,
        "remove_layer",
        json!({ "document_id": id2, "layer_id": owner }),
    );
    let mut removed_ids: Vec<u64> = removed["removed_layer_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_u64().unwrap())
        .collect();
    removed_ids.sort_unstable();
    let mut expected = vec![owner, mask];
    expected.sort_unstable();
    assert_eq!(removed_ids, expected);
    assert_eq!(removed["remaining_layers"], 3);
    let remaining = layer_ids(&mut bridge, &id2);
    assert!(!remaining.contains(&owner) && !remaining.contains(&mask));
    let error = err(
        &mut bridge,
        "remove_layer",
        json!({ "document_id": id2, "layer_id": 9999 }),
    );
    assert_eq!(error["code"], "NOT_FOUND");
    assert_eq!(error["field"], "layer_id");
    let restored = ok(&mut bridge, "undo", json!({ "document_id": id2 }));
    assert_eq!(restored["applied"], 1);
    let after_undo = layer_ids(&mut bridge, &id2);
    assert!(after_undo.contains(&owner) && after_undo.contains(&mask));
    // Duplicating a masked layer copies its mask as well.
    let dup_masked = ok(
        &mut bridge,
        "duplicate_layer",
        json!({ "document_id": id2, "layer_id": owner }),
    );
    let dup_masked_id = dup_masked["layer_id"].as_u64().unwrap();
    assert!(dup_masked_id != owner && dup_masked_id != mask);
    assert_eq!(
        layer_ids(&mut bridge, &id2).len(),
        after_undo.len() + 2,
        "the copy brings its own mask"
    );

    // merge_down on a fresh stack [base3, p, q].
    let doc3 = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 32, "height": 32 }),
    );
    let id3 = doc3["document_id"].as_str().unwrap().to_owned();
    let p = ok(
        &mut bridge,
        "add_layer",
        json!({ "document_id": id3, "name": "p" }),
    )["layer_id"]
        .as_u64()
        .unwrap();
    let q = ok(
        &mut bridge,
        "add_layer",
        json!({ "document_id": id3, "name": "q" }),
    )["layer_id"]
        .as_u64()
        .unwrap();
    let merged = ok(
        &mut bridge,
        "merge_down",
        json!({ "document_id": id3, "layer_id": p }),
    );
    let m = merged["layer_id"].as_u64().unwrap();
    assert_eq!(merged["source_layer_id"], p);
    assert_eq!(merged["layer"]["name"], "p");
    assert_eq!(layer_ids(&mut bridge, &id3), vec![m, q]);
    // The bottom layer has nothing below it.
    let error = err(
        &mut bridge,
        "merge_down",
        json!({ "document_id": id3, "layer_id": m }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "layer_id");

    // Removing every layer is allowed by the kernel and reported with a hint.
    ok(
        &mut bridge,
        "remove_layer",
        json!({ "document_id": id3, "layer_id": q }),
    );
    let last = ok(
        &mut bridge,
        "remove_layer",
        json!({ "document_id": id3, "layer_id": m }),
    );
    assert_eq!(last["remaining_layers"], 0);
    assert!(last["warnings"][0]
        .as_str()
        .unwrap()
        .contains("no layers left"));
    let reborn = ok(
        &mut bridge,
        "add_layer",
        json!({ "document_id": id3, "name": "fresh" }),
    );
    assert_eq!(reborn["active_layer_id"], reborn["layer_id"]);
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Minimal stored (uncompressed) zip writer, just enough for a tiny ORA fixture.
fn stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut directory = Vec::new();
    for (name, data) in entries {
        let offset = out.len() as u32;
        let crc = crc32(data);
        let size = data.len() as u32;
        let name_bytes = name.as_bytes();

        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        directory.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        directory.extend_from_slice(&20u16.to_le_bytes());
        directory.extend_from_slice(&20u16.to_le_bytes());
        directory.extend_from_slice(&0u16.to_le_bytes());
        directory.extend_from_slice(&0u16.to_le_bytes());
        directory.extend_from_slice(&0u16.to_le_bytes());
        directory.extend_from_slice(&0u16.to_le_bytes());
        directory.extend_from_slice(&crc.to_le_bytes());
        directory.extend_from_slice(&size.to_le_bytes());
        directory.extend_from_slice(&size.to_le_bytes());
        directory.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        directory.extend_from_slice(&0u16.to_le_bytes());
        directory.extend_from_slice(&0u16.to_le_bytes());
        directory.extend_from_slice(&0u16.to_le_bytes());
        directory.extend_from_slice(&0u16.to_le_bytes());
        directory.extend_from_slice(&0u32.to_le_bytes());
        directory.extend_from_slice(&offset.to_le_bytes());
        directory.extend_from_slice(name_bytes);
    }
    let directory_offset = out.len() as u32;
    let directory_size = directory.len() as u32;
    out.extend_from_slice(&directory);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&directory_size.to_le_bytes());
    out.extend_from_slice(&directory_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn png_rgba(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
    use image::ImageEncoder;
    let mut buffer = Vec::new();
    let image = image::RgbaImage::from_pixel(width, height, image::Rgba(rgba));
    image::codecs::png::PngEncoder::new(&mut buffer)
        .write_image(
            image.as_raw(),
            width,
            height,
            image::ExtendedColorType::Rgba8,
        )
        .expect("encode png");
    buffer
}

/// A 16x16 OpenRaster file with two layers and one group: base, group(child).
fn grouped_ora() -> Vec<u8> {
    let transparent = png_rgba(16, 16, [0, 0, 0, 0]);
    let white = png_rgba(16, 16, [255, 255, 255, 255]);
    let stack = r#"<?xml version="1.0" encoding="UTF-8"?>
<image version="0.0.3" w="16" h="16" xres="72" yres="72">
  <stack>
    <layer name="base" src="data/layer0.png" x="0" y="0" opacity="1.0" visibility="visible" composite-op="svg:src-over"/>
    <stack name="group" opacity="1.0" visibility="visible" composite-op="svg:src-over">
      <layer name="child" src="data/layer1.png" x="0" y="0" opacity="1.0" visibility="visible" composite-op="svg:src-over"/>
    </stack>
  </stack>
</image>
"#;
    stored_zip(&[
        ("mimetype", b"image/openraster"),
        ("stack.xml", stack.as_bytes()),
        ("mergedimage.png", &white),
        ("Thumbnails/thumbnail.png", &white),
        ("data/layer0.png", &transparent),
        ("data/layer1.png", &transparent),
    ])
}

#[test]
fn imported_groups_accept_reorder_into_keep_children_and_flatten() {
    let mut bridge = bridge();
    let dir = tempfile::tempdir().expect("temp dir");
    let ora_path = dir.path().join("grouped.ora");
    std::fs::write(&ora_path, grouped_ora()).expect("write fixture");
    let path = ora_path.display().to_string();

    let opened = ok(&mut bridge, "open_document", json!({ "path": path }));
    assert_eq!(opened["layers"], 3);
    let id = opened["document_id"].as_str().unwrap().to_owned();
    let info = ok(&mut bridge, "document_info", json!({ "document_id": id }));
    let layers = info["layers"].as_array().unwrap().clone();
    let group = layers
        .iter()
        .find(|layer| layer["group"] == true)
        .expect("group imported");
    let group_id = group["layer_id"].as_u64().unwrap();
    let child = layers
        .iter()
        .find(|layer| layer["name"] == "child")
        .expect("child imported");
    let child_id = child["layer_id"].as_u64().unwrap();
    assert_eq!(child["parent_layer_id"], group_id);

    // The only child has no lower sibling inside its group.
    let error = err(
        &mut bridge,
        "merge_down",
        json!({ "document_id": id, "layer_id": child_id }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "layer_id");

    // A new layer lands in the root stack; "into" moves it inside the group.
    let extra = ok(
        &mut bridge,
        "add_layer",
        json!({ "document_id": id, "name": "extra" }),
    );
    let extra_id = extra["layer_id"].as_u64().unwrap();
    let moved = ok(
        &mut bridge,
        "reorder_layer",
        json!({
            "document_id": id, "layer_id": extra_id, "position": "into", "target_layer_id": group_id
        }),
    );
    assert_eq!(moved["parent_layer_id"], group_id);
    let info = ok(&mut bridge, "document_info", json!({ "document_id": id }));
    assert_eq!(layer_of(&info, extra_id)["parent_layer_id"], group_id);

    // "into" places the moved layer above the existing children, so the moved
    // layer now has the child as its lower sibling and merges into it.
    let merged = ok(
        &mut bridge,
        "merge_down",
        json!({ "document_id": id, "layer_id": extra_id }),
    );
    let merged_id = merged["layer_id"].as_u64().unwrap();
    assert_eq!(merged["parent_layer_id"], group_id);
    assert_eq!(merged["layer"]["name"], "extra");

    // keep_group_children deletes only the group container.
    let removed = ok(
        &mut bridge,
        "remove_layer",
        json!({ "document_id": id, "layer_id": group_id, "keep_group_children": true }),
    );
    assert_eq!(removed["removed_layer_ids"], json!([group_id]));
    assert_eq!(removed["remaining_layers"], 2, "base plus the merged child");
    let info = ok(&mut bridge, "document_info", json!({ "document_id": id }));
    assert_eq!(layer_of(&info, merged_id)["parent_layer_id"], 0);
    assert!(info["layers"]
        .as_array()
        .unwrap()
        .iter()
        .all(|layer| layer["layer_id"] != group_id));

    // A group target flattens itself into one raster layer; undo restores it.
    let reopened = ok(&mut bridge, "open_document", json!({ "path": path }));
    let id2 = reopened["document_id"].as_str().unwrap().to_owned();
    let info = ok(&mut bridge, "document_info", json!({ "document_id": id2 }));
    let group2 = info["layers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|layer| layer["group"] == true)
        .expect("group imported")["layer_id"]
        .as_u64()
        .unwrap();
    let flat = ok(
        &mut bridge,
        "merge_down",
        json!({ "document_id": id2, "layer_id": group2 }),
    );
    let flat_id = flat["layer_id"].as_u64().unwrap();
    assert_eq!(flat["parent_layer_id"], 0);
    let ids = layer_ids(&mut bridge, &id2);
    assert_eq!(ids.len(), 2, "base plus the flattened group");
    assert!(ids.contains(&flat_id));
    let undone = ok(&mut bridge, "undo", json!({ "document_id": id2 }));
    assert_eq!(undone["applied"], 1);
    assert_eq!(layer_ids(&mut bridge, &id2).len(), 3);
    assert!(layer_ids(&mut bridge, &id2).contains(&group2));
}

fn base64_decode(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\n' | b'\r' => continue,
            other => panic!("unexpected base64 byte {other}"),
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    out
}

#[test]
fn mask_can_be_added_painted_and_linked() {
    let mut bridge = bridge();
    let dir = tempfile::tempdir().expect("temp dir");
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
    let brush = ok(&mut bridge, "load_brush", json!({ "preset": "round-wide" }));
    let brush_id = brush["brush_id"].as_str().unwrap().to_owned();
    let line = json!([
        { "x": 10.0, "y": 64.0, "pressure": 1.0 },
        { "x": 118.0, "y": 64.0, "pressure": 1.0 }
    ]);
    ok(
        &mut bridge,
        "stroke",
        json!({
            "document_id": id, "brush_id": brush_id, "layer_id": layer_id,
            "color": "#000000FF", "points": line
        }),
    );
    let before_mask = export_to(&mut bridge, &id, &dir.path().join("before-mask.png"));
    let (covered_before, _) = png_stats(&before_mask);
    assert!(covered_before > 0);

    let masked = ok(
        &mut bridge,
        "add_mask",
        json!({ "document_id": id, "layer_id": layer_id }),
    );
    let mask_id = masked["mask_layer_id"].as_u64().unwrap();
    assert!(mask_id > layer_id);
    assert_eq!(
        masked["active_layer_id"], mask_id,
        "the new mask becomes the active layer"
    );
    assert_eq!(masked["mask"]["mask"], true);
    assert_eq!(masked["mask"]["parent_layer_id"], layer_id);
    assert!(masked["warnings"][0]
        .as_str()
        .unwrap()
        .contains("paints the mask"));

    // An empty mask hides nothing.
    let after_add = export_to(&mut bridge, &id, &dir.path().join("after-add.png"));
    assert_eq!(
        after_add, before_mask,
        "an empty mask must not change the image"
    );

    // Validation: one mask per layer, never on a mask, layer must exist.
    let error = err(
        &mut bridge,
        "add_mask",
        json!({ "document_id": id, "layer_id": layer_id }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "layer_id");
    assert_eq!(error["details"]["mask_layer_id"], mask_id);
    let error = err(
        &mut bridge,
        "add_mask",
        json!({ "document_id": id, "layer_id": mask_id }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "layer_id");
    let error = err(
        &mut bridge,
        "add_mask",
        json!({ "document_id": id, "layer_id": 9999 }),
    );
    assert_eq!(error["code"], "NOT_FOUND");
    assert_eq!(error["field"], "layer_id");

    // Paint the mask (active layer, no layer_id): dark ink hides the band.
    let painted = ok(
        &mut bridge,
        "stroke",
        json!({
            "document_id": id, "brush_id": brush_id, "color": "#000000FF", "points": line
        }),
    );
    assert_eq!(painted["layer_id"], mask_id);
    assert_eq!(painted["changed"], true);
    let masked_png = export_to(&mut bridge, &id, &dir.path().join("masked.png"));
    let (covered_after, _) = png_stats(&masked_png);
    assert!(
        covered_after * 2 < covered_before,
        "painting the mask must hide the band: {covered_after} vs {covered_before}"
    );

    // set_mask_linked toggles the link flag on the mask layer id.
    let unlinked = ok(
        &mut bridge,
        "set_mask_linked",
        json!({ "document_id": id, "mask_layer_id": mask_id, "linked": false }),
    );
    assert_eq!(unlinked["linked"], false);
    assert_eq!(unlinked["changed"], true);
    assert_eq!(unlinked["layer_id"], layer_id);
    assert_eq!(unlinked["mask"]["mask_linked"], false);
    let info = ok(&mut bridge, "document_info", json!({ "document_id": id }));
    assert_eq!(layer_of(&info, mask_id)["mask_linked"], false);
    let again = ok(
        &mut bridge,
        "set_mask_linked",
        json!({ "document_id": id, "mask_layer_id": mask_id, "linked": false }),
    );
    assert_eq!(again["changed"], false);
    let error = err(
        &mut bridge,
        "set_mask_linked",
        json!({ "document_id": id, "mask_layer_id": layer_id, "linked": true }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "mask_layer_id");
    let error = err(
        &mut bridge,
        "set_mask_linked",
        json!({ "document_id": id, "mask_layer_id": mask_id, "linked": "yes" }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "linked");
    let error = err(
        &mut bridge,
        "set_mask_linked",
        json!({ "document_id": id, "mask_layer_id": 9999, "linked": true }),
    );
    assert_eq!(error["code"], "NOT_FOUND");
    assert_eq!(error["field"], "mask_layer_id");
}

#[test]
fn select_history_jumps_between_retained_states() {
    let mut bridge = bridge();
    let doc = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 32, "height": 32 }),
    );
    let id = doc["document_id"].as_str().unwrap().to_owned();
    let base = doc["active_layer_id"].as_u64().unwrap();
    for mode in ["multiply", "screen", "overlay"] {
        ok(
            &mut bridge,
            "set_blend",
            json!({ "document_id": id, "layer_id": base, "blend": mode }),
        );
    }
    let blend = |bridge: &mut Bridge| -> Value {
        let info = ok(bridge, "document_info", json!({ "document_id": id }));
        layer_of(&info, base)["blend"].clone()
    };
    assert_eq!(blend(&mut bridge), "overlay");
    assert_eq!(
        ok(&mut bridge, "document_info", json!({ "document_id": id }))["history"]["undo"],
        3
    );

    // Jump backwards: three undo steps in one call, newest action first.
    let back = ok(
        &mut bridge,
        "select_history",
        json!({ "document_id": id, "depth": 0 }),
    );
    assert_eq!(back["changed"], true);
    assert_eq!(back["direction"], "undo");
    assert_eq!(back["previous_depth"], 3);
    assert_eq!(back["depth"], 0);
    assert_eq!(back["moved"], 3);
    assert_eq!(back["actions"].as_array().unwrap().len(), 3);
    assert_eq!(back["actions"][0]["kind"], 10);
    assert_eq!(back["history"]["undo"], 0);
    assert_eq!(back["history"]["redo"], 3);
    assert_eq!(back["can_undo"], false);
    assert_eq!(blend(&mut bridge), "normal");

    // Jump forwards into the redo stack, exactly what stepping redo would do.
    let forward = ok(
        &mut bridge,
        "select_history",
        json!({ "document_id": id, "depth": 2 }),
    );
    assert_eq!(forward["changed"], true);
    assert_eq!(forward["direction"], "redo");
    assert_eq!(forward["previous_depth"], 0);
    assert_eq!(forward["moved"], 2);
    assert_eq!(forward["history"]["undo"], 2);
    assert_eq!(forward["history"]["redo"], 1);
    assert_eq!(blend(&mut bridge), "screen");

    // Selecting the current depth is a no-op and does not bump the revision.
    let revision =
        ok(&mut bridge, "document_info", json!({ "document_id": id }))["revision"].clone();
    let same = ok(
        &mut bridge,
        "select_history",
        json!({ "document_id": id, "depth": 2 }),
    );
    assert_eq!(same["changed"], false);
    assert_eq!(same["moved"], 0);
    assert_eq!(same["revision"], revision);

    // To the newest state and back to the oldest.
    let newest = ok(
        &mut bridge,
        "select_history",
        json!({ "document_id": id, "depth": 3 }),
    );
    assert_eq!(newest["history"]["undo"], 3);
    assert_eq!(newest["history"]["redo"], 0);
    assert_eq!(newest["can_redo"], false);
    assert_eq!(blend(&mut bridge), "overlay");
    let oldest = ok(
        &mut bridge,
        "select_history",
        json!({ "document_id": id, "depth": 0 }),
    );
    assert_eq!(oldest["history"]["undo"], 0);
    assert_eq!(blend(&mut bridge), "normal");

    for depth in [-1, 4] {
        let error = err(
            &mut bridge,
            "select_history",
            json!({ "document_id": id, "depth": depth }),
        );
        assert_eq!(error["code"], "INVALID_ARGUMENT");
        assert_eq!(error["field"], "depth");
    }
    let error = err(
        &mut bridge,
        "select_history",
        json!({ "document_id": id, "depth": 0, "steps": 1 }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "steps");
    let error = err(
        &mut bridge,
        "select_history",
        json!({ "document_id": "doc-404", "depth": 0 }),
    );
    assert_eq!(error["code"], "NOT_FOUND");
}

#[test]
fn layer_preview_renders_one_layer_and_reports_its_kind() {
    let mut bridge = bridge();
    let doc = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 160, "height": 80 }),
    );
    let id = doc["document_id"].as_str().unwrap().to_owned();
    let base = doc["active_layer_id"].as_u64().unwrap();
    let layer = ok(
        &mut bridge,
        "add_layer",
        json!({ "document_id": id, "name": "ink" }),
    );
    let layer_id = layer["layer_id"].as_u64().unwrap();
    let brush = ok(&mut bridge, "load_brush", json!({ "preset": "round-wide" }));
    let brush_id = brush["brush_id"].as_str().unwrap().to_owned();
    let line = json!([
        { "x": 30.0, "y": 40.0, "pressure": 1.0 },
        { "x": 120.0, "y": 40.0, "pressure": 1.0 }
    ]);
    ok(
        &mut bridge,
        "stroke",
        json!({
            "document_id": id, "brush_id": brush_id, "layer_id": layer_id,
            "size": 16, "color": "#000000FF", "points": line
        }),
    );

    let before = ok(&mut bridge, "document_info", json!({ "document_id": id }))["revision"].clone();
    let preview = ok(
        &mut bridge,
        "layer_preview",
        json!({ "document_id": id, "layer_id": layer_id, "max_width": 80, "max_height": 80 }),
    );
    assert_eq!(preview["ok"], true);
    assert_eq!(preview["layer_id"], layer_id);
    assert_eq!(preview["layer_name"], "ink");
    assert_eq!(preview["layer_kind"], "raster");
    assert_eq!(preview["width"], 80, "scaled to fit the bound");
    assert_eq!(preview["height"], 40, "aspect ratio preserved");
    assert_eq!(preview["source_width"], 160);
    assert_eq!(preview["mime_type"], "image/png");
    let data = preview["image"]["data"].as_str().unwrap();
    assert!(data.starts_with("iVBORw0KGgo"));
    let visible = preview["non_transparent_pixels"].as_u64().unwrap();
    assert!(visible > 0, "the stroke must show in the layer preview");
    assert!(visible < 80 * 40, "background stays transparent: {visible}");
    // Raw content: black where the stroke is, transparent elsewhere.
    let decoded = image::load_from_memory(&base64_decode(data))
        .expect("decode preview png")
        .to_rgba8();
    let center = decoded.get_pixel(40, 20).0;
    let corner = decoded.get_pixel(0, 0).0;
    assert!(center[3] > 200 && center[0] < 80, "stroke pixel {center:?}");
    assert_eq!(corner[3], 0, "empty area must be transparent {corner:?}");
    let after = ok(&mut bridge, "document_info", json!({ "document_id": id }))["revision"].clone();
    assert_eq!(after, before, "layer_preview must not mutate the document");

    // The opaque base layer fills the whole proxy; the bound never enlarges.
    let full = ok(
        &mut bridge,
        "layer_preview",
        json!({ "document_id": id, "layer_id": base, "max_width": 2048, "max_height": 2048 }),
    );
    assert_eq!(full["width"], 160);
    assert_eq!(full["height"], 80);
    assert_eq!(full["scale"], 1.0);
    assert_eq!(full["non_transparent_pixels"], 160 * 80);

    // A mask renders as an opaque greyscale thumbnail: dark where it hides.
    let masked = ok(
        &mut bridge,
        "add_mask",
        json!({ "document_id": id, "layer_id": layer_id }),
    );
    let mask_id = masked["mask_layer_id"].as_u64().unwrap();
    ok(
        &mut bridge,
        "stroke",
        json!({
            "document_id": id, "brush_id": brush_id, "layer_id": mask_id,
            "size": 16, "color": "#000000FF", "points": line
        }),
    );
    let mask_preview = ok(
        &mut bridge,
        "layer_preview",
        json!({ "document_id": id, "layer_id": mask_id, "max_width": 80, "max_height": 80 }),
    );
    assert_eq!(mask_preview["layer_kind"], "mask");
    assert_eq!(mask_preview["non_transparent_pixels"], 80 * 40);
    let mask_pixels = image::load_from_memory(&base64_decode(
        mask_preview["image"]["data"].as_str().unwrap(),
    ))
    .expect("decode mask preview png")
    .to_rgba8();
    let hidden = mask_pixels.get_pixel(40, 20).0;
    let shown = mask_pixels.get_pixel(0, 0).0;
    assert_eq!(hidden[3], 255, "mask thumbnails are opaque");
    assert!(
        hidden[0] < 80,
        "painted mask area must be dark in the thumbnail: {hidden:?}"
    );
    assert!(
        shown[0] > 200,
        "unpainted mask area must be light in the thumbnail: {shown:?}"
    );

    let error = err(
        &mut bridge,
        "layer_preview",
        json!({ "document_id": id, "layer_id": 9999 }),
    );
    assert_eq!(error["code"], "NOT_FOUND");
    assert_eq!(error["field"], "layer_id");
    let error = err(
        &mut bridge,
        "layer_preview",
        json!({ "document_id": id, "layer_id": layer_id, "max_width": 4 }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "max_width");
    let error = err(
        &mut bridge,
        "layer_preview",
        json!({ "document_id": id, "layer_id": layer_id, "layer": 1 }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "layer");
}

fn png_rgb(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    use image::ImageEncoder;
    let mut buffer = Vec::new();
    let mut image = image::RgbaImage::new(width, height);
    for y in 0..height {
        for x in 0..width {
            image.put_pixel(x, y, image::Rgba(pixel(x, y)));
        }
    }
    image::codecs::png::PngEncoder::new(&mut buffer)
        .write_image(
            image.as_raw(),
            width,
            height,
            image::ExtendedColorType::Rgba8,
        )
        .expect("encode png");
    buffer
}

#[test]
fn analyze_reference_returns_palette_and_index_grid() {
    let mut bridge = bridge();
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("half.png");
    let bytes = png_rgb(64, 32, |x, _y| {
        if x < 32 {
            [255, 0, 0, 255]
        } else {
            [0, 0, 255, 255]
        }
    });
    std::fs::write(&path, &bytes).expect("write reference");

    let result = ok(
        &mut bridge,
        "analyze_reference",
        json!({ "path": path.display().to_string(), "max_colors": 2, "resolution": 64 }),
    );
    assert_eq!(result["width"], 64);
    assert_eq!(result["height"], 32);
    assert_eq!(result["sample"]["width"], 64);
    assert_eq!(result["sample"]["height"], 32);
    let palette = result["palette"].as_array().expect("palette");
    assert_eq!(palette.len(), 2);
    let colors: Vec<&str> = palette
        .iter()
        .map(|entry| entry["color"].as_str().unwrap())
        .collect();
    assert!(
        colors.contains(&"#FF0000") && colors.contains(&"#0000FF"),
        "{colors:?}"
    );
    for entry in palette {
        let share = entry["share"].as_f64().unwrap();
        assert!((share - 0.5).abs() < 0.05, "{entry}");
    }
    let grid = &result["grid"];
    assert_eq!(grid["cols"], 16);
    assert_eq!(grid["rows"], 8, "cells follow the 2:1 aspect");
    let cells = grid["cells"].as_array().unwrap();
    assert_eq!(cells.len(), 8);
    let red_index = palette
        .iter()
        .find(|entry| entry["color"] == "#FF0000")
        .unwrap()["index"]
        .clone();
    let blue_index = palette
        .iter()
        .find(|entry| entry["color"] == "#0000FF")
        .unwrap()["index"]
        .clone();
    assert_eq!(cells[0][0], red_index);
    assert_eq!(cells[0][15], blue_index);
    assert_eq!(cells[7][0], red_index);
    assert_eq!(cells[7][15], blue_index);

    let error = err(
        &mut bridge,
        "analyze_reference",
        json!({ "path": path.display().to_string(), "max_colors": 1 }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "max_colors");
    let error = err(
        &mut bridge,
        "analyze_reference",
        json!({ "path": dir.path().join("missing.png").display().to_string() }),
    );
    assert_eq!(error["code"], "IO_ERROR");
}

#[test]
fn trace_reference_flat_paints_outer_regions_then_holes() {
    let mut bridge = bridge();
    let dir = tempfile::tempdir().expect("temp dir");
    let reference = dir.path().join("square.png");
    let bytes = png_rgb(64, 64, |x, y| {
        if (16..48).contains(&x) && (16..48).contains(&y) {
            [255, 0, 0, 255]
        } else {
            [255, 255, 255, 255]
        }
    });
    std::fs::write(&reference, &bytes).expect("write reference");
    let doc = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 64, "height": 64 }),
    );
    let id = doc["document_id"].as_str().unwrap().to_owned();

    let result = ok(
        &mut bridge,
        "trace_reference",
        json!({
            "document_id": id, "path": reference.display().to_string(),
            "style": "flat", "colors": 2, "min_area": 4, "simplify": 0.5, "resolution": 64
        }),
    );
    assert_eq!(result["style"], "flat");
    assert_eq!(result["layer_id"], doc["active_layer_id"]);
    assert_eq!(result["regions"]["painted"], 2, "{result}");
    assert_eq!(result["regions"]["found"], 2);
    assert_eq!(result["regions"]["dropped_small"], 0);
    assert_eq!(result["regions"]["dropped_limit"], 0);
    assert_eq!(result["selection_restored"], true);
    assert!(
        result["regions"]["points_total"].as_u64().unwrap() >= 8,
        "{result}"
    );

    let exported = export_to(&mut bridge, &id, &dir.path().join("flat.png"));
    let flat = image::load_from_memory(&exported)
        .expect("decode flat export")
        .to_rgba8();
    assert_eq!(
        flat.get_pixel(4, 4).0,
        [255, 255, 255, 255],
        "outer white region covers the canvas"
    );
    assert_eq!(
        flat.get_pixel(32, 32).0,
        [255, 0, 0, 255],
        "the red square (a region nested in white) is painted on top"
    );
    assert_eq!(flat.get_pixel(20, 20).0, [255, 0, 0, 255]);
    assert_eq!(flat.get_pixel(60, 60).0, [255, 255, 255, 255]);
    let info = ok(&mut bridge, "document_info", json!({ "document_id": id }));
    assert_eq!(
        info["selection_enabled"], false,
        "the selection must be restored after tracing"
    );

    // A flat trace onto a mask is rejected; so are bad arguments and layers.
    let masked = ok(
        &mut bridge,
        "add_layer",
        json!({ "document_id": id, "name": "m", "mask": true }),
    );
    let mask_id = masked["mask_layer_id"].as_u64().unwrap();
    let path = reference.display().to_string();
    let error = err(
        &mut bridge,
        "trace_reference",
        json!({ "document_id": id, "path": path, "layer_id": mask_id }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "layer_id");
    let error = err(
        &mut bridge,
        "trace_reference",
        json!({ "document_id": id, "path": path, "style": "oil" }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "style");
    let error = err(
        &mut bridge,
        "trace_reference",
        json!({ "document_id": id, "path": path, "colors": 1 }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "colors");
    let error = err(
        &mut bridge,
        "trace_reference",
        json!({ "document_id": id, "path": path, "resolution": 8 }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "resolution");
    let error = err(
        &mut bridge,
        "trace_reference",
        json!({ "document_id": id, "path": path, "layer_id": 9999 }),
    );
    assert_eq!(error["code"], "NOT_FOUND");
    assert_eq!(error["field"], "layer_id");
    let error = err(
        &mut bridge,
        "trace_reference",
        json!({ "document_id": id, "path": path, "style": "strokes", "brush": "nope" }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "brush");
}

#[test]
fn trace_reference_strokes_paints_layered_brush_marks() {
    let mut bridge = bridge();
    let dir = tempfile::tempdir().expect("temp dir");
    let reference = dir.path().join("duo.png");
    let bytes = png_rgb(48, 48, |x, _y| {
        if x < 24 {
            [220, 30, 30, 255]
        } else {
            [30, 60, 220, 255]
        }
    });
    std::fs::write(&reference, &bytes).expect("write reference");
    let doc = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 48, "height": 48 }),
    );
    let id = doc["document_id"].as_str().unwrap().to_owned();
    let blank = export_to(&mut bridge, &id, &dir.path().join("blank.png"));

    let result = ok(
        &mut bridge,
        "trace_reference",
        json!({
            "document_id": id, "path": reference.display().to_string(),
            "style": "strokes", "stroke_count": 24, "resolution": 48,
            "brush": "round-pressure", "max_size": 10, "colors": 4
        }),
    );
    assert_eq!(result["style"], "strokes");
    assert_eq!(result["brush"], "round-pressure");
    let passes = result["passes"].as_array().unwrap();
    assert_eq!(passes.len(), 3);
    let attempted = result["strokes"]["attempted"].as_u64().unwrap();
    let drawn = result["strokes"]["drawn"].as_u64().unwrap();
    assert!(attempted >= 24, "one stroke per grid cell: {attempted}");
    assert_eq!(drawn, attempted);
    assert_eq!(
        passes
            .iter()
            .map(|pass| pass["drawn"].as_u64().unwrap())
            .sum::<u64>(),
        attempted
    );
    assert!(result["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|warning| warning.as_str().unwrap().contains("ignored")));
    assert!(result["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|warning| warning.as_str().unwrap().contains("history")));

    let painted = export_to(&mut bridge, &id, &dir.path().join("strokes.png"));
    assert_ne!(painted, blank, "strokes must change the canvas");
    let image = image::load_from_memory(&painted)
        .expect("decode strokes export")
        .to_rgba8();
    let mut coloured = 0u64;
    let mut left_red = 0u64;
    let mut right_blue = 0u64;
    for y in 0..48 {
        for x in 0..48 {
            let [r, g, b, a] = image.get_pixel(x, y).0;
            if a > 0 && (r < 250 || g < 250 || b < 250) {
                coloured += 1;
                if x < 20 && i32::from(r) > i32::from(b) + 30 {
                    left_red += 1;
                }
                if x > 28 && i32::from(b) > i32::from(r) + 30 {
                    right_blue += 1;
                }
            }
        }
    }
    assert!(
        coloured > 100,
        "strokes should cover much of the canvas: {coloured}"
    );
    assert!(left_red > 20, "left side carries red strokes: {left_red}");
    assert!(
        right_blue > 20,
        "right side carries blue strokes: {right_blue}"
    );
}

#[test]
fn preview_crop_and_grid_overlay_metadata() {
    let mut bridge = bridge();
    let doc = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 160, "height": 80 }),
    );
    let id = doc["document_id"].as_str().unwrap().to_owned();

    let cropped = ok(
        &mut bridge,
        "preview",
        json!({
            "document_id": id,
            "crop": { "x": 40, "y": 20, "width": 80, "height": 40 },
            "max_width": 512, "max_height": 512
        }),
    );
    assert_eq!(cropped["width"], 80);
    assert_eq!(cropped["height"], 40);
    assert_eq!(cropped["scale"], 1.0);
    assert_eq!(cropped["source_width"], 160);
    assert_eq!(cropped["crop"]["x"], 40.0);
    assert_eq!(cropped["crop"]["y"], 20.0);
    assert_eq!(cropped["crop"]["width"], 80.0);
    assert_eq!(cropped["crop"]["height"], 40.0);

    let scaled = ok(
        &mut bridge,
        "preview",
        json!({
            "document_id": id,
            "crop": { "x": 40, "y": 20, "width": 80, "height": 40 },
            "max_width": 40
        }),
    );
    assert_eq!(scaled["width"], 40);
    assert_eq!(scaled["height"], 20);
    assert_eq!(scaled["scale"], 0.5);

    let gridded = ok(
        &mut bridge,
        "preview",
        json!({
            "document_id": id,
            "crop": { "x": 0, "y": 0, "width": 75, "height": 30 },
            "grid": 25, "max_width": 512
        }),
    );
    assert_eq!(gridded["width"], 75);
    assert_eq!(gridded["height"], 30);
    assert_eq!(gridded["grid"]["step"], 25);
    assert_eq!(gridded["grid"]["x"], json!([25.0, 50.0]));
    assert_eq!(gridded["grid"]["y"], json!([25.0]));
    let decoded =
        image::load_from_memory(&base64_decode(gridded["image"]["data"].as_str().unwrap()))
            .expect("decode gridded preview")
            .to_rgba8();
    let vertical_line = decoded.get_pixel(25, 5).0;
    let horizontal_line = decoded.get_pixel(5, 25).0;
    let plain = decoded.get_pixel(10, 5).0;
    assert!(
        vertical_line[0] > 200 && vertical_line[2] > 200 && vertical_line[1] < 160,
        "vertical grid line must be magenta: {vertical_line:?}"
    );
    assert_eq!(horizontal_line, vertical_line);
    assert_eq!(
        plain,
        [255, 255, 255, 255],
        "pixels off the grid stay untouched: {plain:?}"
    );

    let error = err(
        &mut bridge,
        "preview",
        json!({ "document_id": id, "crop": { "x": 200, "y": 0, "width": 10, "height": 10 } }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "crop.x");
    let error = err(
        &mut bridge,
        "preview",
        json!({ "document_id": id, "crop": { "x": 0, "y": 0, "width": 0, "height": 10 } }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "crop");
    let error = err(
        &mut bridge,
        "preview",
        json!({ "document_id": id, "grid": 0 }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "grid");

    let wide = ok(
        &mut bridge,
        "create_document",
        json!({ "width": 600, "height": 8 }),
    );
    let error = err(
        &mut bridge,
        "preview",
        json!({ "document_id": wide["document_id"], "grid": 1, "max_width": 64 }),
    );
    assert_eq!(error["code"], "INVALID_ARGUMENT");
    assert_eq!(error["field"], "grid");
    assert!(error["message"]
        .as_str()
        .unwrap()
        .contains("at most 512 lines"));
}
