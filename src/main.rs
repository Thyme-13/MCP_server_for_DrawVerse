//! Entry point: stdio MCP server, plus a `--self-check` smoke run.
//!
//! Nothing is printed to stdout except protocol frames; `--self-check` prints one
//! JSON document to stdout and exits, which makes it usable in CI.

use mcp_server_for_drawverse::mcp::McpServer;
use mcp_server_for_drawverse::{Bridge, Limits};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
mcp-server-for-drawverse — headless DrawVerse painting kernel as a stdio MCP server

USAGE:
    mcp-server-for-drawverse [OPTIONS]

OPTIONS:
    --export-root <DIR>   Sandbox every exported file under DIR (created if missing)
    --max-points <N>      Maximum points accepted per stroke call (default 100000)
    --max-documents <N>   Maximum simultaneously open documents (default 8)
    --verbose             Log protocol/diagnostic messages to stderr
    --self-check          Run create_document -> load_brush -> stroke -> export, print JSON, exit
    --version             Print version and kernel ABI
    -h, --help            Print this help

STABILITY: experimental. Documents live in memory only; a crash loses everything
that was not exported. Do not use for unattended work on important artwork.
LICENSE: CC BY-NC-SA 4.0 — non-commercial, local/study use only.
";

fn main() -> ExitCode {
    let mut limits = Limits::default();
    let mut verbose = false;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--export-root" => match args.next() {
                Some(value) => {
                    let path = PathBuf::from(value);
                    if let Err(error) = std::fs::create_dir_all(&path) {
                        eprintln!("cannot create --export-root {}: {error}", path.display());
                        return ExitCode::FAILURE;
                    }
                    limits.export_root = Some(path);
                }
                None => {
                    eprintln!("--export-root needs a directory");
                    return ExitCode::FAILURE;
                }
            },
            "--max-points" => match args.next().and_then(|v| v.parse::<usize>().ok()) {
                Some(value) if value > 0 => limits.max_points = value,
                _ => {
                    eprintln!("--max-points needs a positive integer");
                    return ExitCode::FAILURE;
                }
            },
            "--max-documents" => match args.next().and_then(|v| v.parse::<usize>().ok()) {
                Some(value) if value > 0 => limits.max_documents = value,
                _ => {
                    eprintln!("--max-documents needs a positive integer");
                    return ExitCode::FAILURE;
                }
            },
            "--verbose" => verbose = true,
            "--self-check" => return self_check(limits),
            "--version" => {
                println!(
                    "mcp-server-for-drawverse {} (kernel ABI {})",
                    env!("CARGO_PKG_VERSION"),
                    mcp_server_for_drawverse::kernel_abi()
                );
                return ExitCode::SUCCESS;
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("unknown argument {other}\n\n{USAGE}");
                return ExitCode::FAILURE;
            }
        }
    }

    let mut server = McpServer::new(Bridge::new(limits), verbose);
    if let Err(error) = server.run() {
        eprintln!("stdio transport failed: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// Drives the same `Bridge::call_tool` path an MCP client would use.
fn self_check(limits: Limits) -> ExitCode {
    let mut bridge = Bridge::new(limits);
    let mut report = Vec::new();

    let steps: Vec<(&str, Value)> = vec![(
        "create_document",
        json!({ "width": 256, "height": 256, "background": "#FFFFFFFF", "resolution": 72 }),
    )];

    let mut document_id = String::new();
    for (name, arguments) in steps {
        match bridge.call_tool(name, Some(&arguments)) {
            Ok(result) => {
                if let Some(id) = result.get("document_id").and_then(Value::as_str) {
                    document_id = id.to_owned();
                }
                report.push(json!({ "tool": name, "ok": true, "result": result }));
            }
            Err(error) => {
                report.push(json!({ "tool": name, "ok": false, "error": error.to_json() }));
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({ "ok": false, "steps": report }))
                        .unwrap_or_default()
                );
                return ExitCode::FAILURE;
            }
        }
    }

    // Written outside the crate (../out), same as the example, so a smoke run
    // never pollutes the checkout.
    let export_dir = PathBuf::from("../out");
    if let Err(error) = std::fs::create_dir_all(&export_dir) {
        eprintln!("cannot create {}: {error}", export_dir.display());
        return ExitCode::FAILURE;
    }
    let export_path = export_dir.join(format!("self-check-{}.png", std::process::id()));
    let follow_up: Vec<(&str, Value)> = vec![
        (
            "add_layer",
            json!({ "document_id": document_id, "name": "ink", "blend": "multiply" }),
        ),
        ("load_brush", json!({ "preset": "round-pressure" })),
    ];
    let mut brush_id = String::new();
    for (name, arguments) in follow_up {
        match bridge.call_tool(name, Some(&arguments)) {
            Ok(result) => {
                if let Some(id) = result.get("brush_id").and_then(Value::as_str) {
                    brush_id = id.to_owned();
                }
                report.push(json!({ "tool": name, "ok": true, "result": result }));
            }
            Err(error) => {
                report.push(json!({ "tool": name, "ok": false, "error": error.to_json() }));
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({ "ok": false, "steps": report }))
                        .unwrap_or_default()
                );
                return ExitCode::FAILURE;
            }
        }
    }

    let stroke = json!({
        "document_id": document_id,
        "brush_id": brush_id,
        "points": [
            { "x": 32.0, "y": 224.0, "pressure": 0.2 },
            { "x": 96.0, "y": 128.0, "pressure": 0.6 },
            { "x": 160.0, "y": 176.0, "pressure": 1.0 },
            { "x": 224.0, "y": 64.0, "pressure": 0.4 }
        ],
        "opacity": 1.0,
        "color": "#1E3A8AFF"
    });
    match bridge.call_tool("stroke", Some(&stroke)) {
        Ok(result) => report.push(json!({ "tool": "stroke", "ok": true, "result": result })),
        Err(error) => {
            report.push(json!({ "tool": "stroke", "ok": false, "error": error.to_json() }));
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({ "ok": false, "steps": report }))
                    .unwrap_or_default()
            );
            return ExitCode::FAILURE;
        }
    }

    let export = json!({
        "document_id": document_id,
        "format": "png",
        "path": export_path.display().to_string(),
        "max_attempts": 3
    });
    match bridge.call_tool("export", Some(&export)) {
        Ok(result) => report.push(json!({ "tool": "export", "ok": true, "result": result })),
        Err(error) => {
            report.push(json!({ "tool": "export", "ok": false, "error": error.to_json() }));
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({ "ok": false, "steps": report }))
                    .unwrap_or_default()
            );
            return ExitCode::FAILURE;
        }
    }

    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "ok": true,
            "kernel_abi": mcp_server_for_drawverse::kernel_abi(),
            "steps": report
        }))
        .unwrap_or_default()
    );
    ExitCode::SUCCESS
}
