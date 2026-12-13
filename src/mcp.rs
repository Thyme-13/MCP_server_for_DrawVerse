//! Minimal Model Context Protocol server over stdio.
//!
//! Transport: newline-delimited JSON-RPC 2.0 on stdin/stdout, exactly what the
//! MCP stdio transport specifies. stdout carries protocol frames only; all
//! diagnostics go to stderr.
//!
//! Implemented surface: `initialize`, `notifications/initialized`, `ping`,
//! `tools/list`, `tools/call`, `exit`. Tool failures are returned as successful
//! RPC responses with `isError: true` so clients can read the machine code.

use crate::bridge::Bridge;
use crate::error::ToolError;
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};

pub const SERVER_NAME: &str = "mcp-server-for-drawverse";
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Newest first; the client's requested version is echoed when supported.
pub const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

pub struct McpServer {
    bridge: Bridge,
    verbose: bool,
}

impl McpServer {
    pub fn new(bridge: Bridge, verbose: bool) -> Self {
        Self { bridge, verbose }
    }

    pub fn run(&mut self) -> io::Result<()> {
        let stdin = io::stdin();
        let mut stdout = io::stdout();
        let mut line = String::new();

        loop {
            line.clear();
            let read = stdin.lock().read_line(&mut line)?;
            if read == 0 {
                break;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            match self.handle_line(trimmed) {
                Outcome::Nothing => {}
                Outcome::Reply(reply) => {
                    let text = serde_json::to_string(&reply)
                        .unwrap_or_else(|_| "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32603,\"message\":\"serialize failure\"}}".to_owned());
                    stdout.write_all(text.as_bytes())?;
                    stdout.write_all(b"\n")?;
                    stdout.flush()?;
                }
                Outcome::Exit => break,
            }
        }
        Ok(())
    }

    fn handle_line(&mut self, line: &str) -> Outcome {
        let message: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(error) => {
                self.log(&format!("parse error: {error}"));
                return Outcome::Reply(rpc_error(Value::Null, -32700, "parse error"));
            }
        };
        if message.is_array() {
            return Outcome::Reply(rpc_error(
                Value::Null,
                -32600,
                "batch requests are not supported by this server",
            ));
        }
        let Some(object) = message.as_object() else {
            return Outcome::Reply(rpc_error(Value::Null, -32600, "invalid request"));
        };

        let id = object.get("id").cloned();
        let method = object.get("method").and_then(Value::as_str);
        let params = object.get("params").cloned().unwrap_or(Value::Null);

        let Some(method) = method else {
            return match id {
                Some(id) => Outcome::Reply(rpc_error(id, -32600, "missing method")),
                None => Outcome::Nothing,
            };
        };

        // Notification: no id, no response (not even on failure).
        let Some(id) = id else {
            match method {
                "notifications/initialized" => self.log("client initialised"),
                "exit" => return Outcome::Exit,
                other => self.log(&format!("ignoring notification {other}")),
            }
            return Outcome::Nothing;
        };

        let reply = match method {
            "initialize" => self.initialize(id, &params),
            "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
            // The `logging` capability is advertised only because this method is
            // implemented; an advertised-but-missing method is a spec violation.
            "logging/setLevel" => self.set_log_level(id, &params),
            "tools/list" => {
                let mut result = self.bridge.list_tools();
                result["nextCursor"] = Value::Null;
                json!({ "jsonrpc": "2.0", "id": id, "result": result })
            }
            "tools/call" => self.tools_call(id, &params),
            other => rpc_error(id, -32601, &format!("method not found: {other}")),
        };
        Outcome::Reply(reply)
    }

    fn initialize(&mut self, id: Value, params: &Value) -> Value {
        let requested = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or(PROTOCOL_VERSIONS[0]);
        let negotiated = PROTOCOL_VERSIONS
            .iter()
            .copied()
            .find(|version| *version == requested)
            .unwrap_or(PROTOCOL_VERSIONS[0]);
        self.log(&format!(
            "initialize from {:?} / {:?}, protocol {negotiated}",
            params
                .get("clientInfo")
                .and_then(|info| info.get("name"))
                .and_then(Value::as_str),
            params
                .get("clientInfo")
                .and_then(|info| info.get("version"))
                .and_then(Value::as_str)
        ));
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": negotiated,
                "capabilities": {
                    "tools": { "listChanged": false },
                    "logging": {}
                },
                "serverInfo": {
                    "name": SERVER_NAME,
                    "version": SERVER_VERSION,
                    "title": "DrawVerse headless painting bridge"
                },
                "instructions": "Headless DrawVerse painting kernel. Workflow: create_document -> \
                                 load_brush -> stroke/fill/selection_* -> export. Nothing is saved \
                                 unless you call export, and a crash loses every unsaved document. \
                                 Experimental: not for unattended work on important artwork."
            }
        })
    }

    fn tools_call(&mut self, id: Value, params: &Value) -> Value {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return rpc_error(id, -32602, "tools/call requires a string `name`");
        };
        let arguments = params.get("arguments");
        match self.bridge.call_tool(name, arguments) {
            Ok(result) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": [{ "type": "text", "text": render(&result) }],
                    "isError": false
                }
            }),
            Err(error) => tool_failure(id, &error),
        }
    }

    fn set_log_level(&mut self, id: Value, params: &Value) -> Value {
        const LEVELS: [&str; 8] = [
            "debug",
            "info",
            "notice",
            "warning",
            "error",
            "critical",
            "alert",
            "emergency",
        ];
        let level = params.get("level").and_then(Value::as_str).unwrap_or("");
        if !LEVELS.contains(&level) {
            return rpc_error(
                id,
                -32602,
                "logging/setLevel requires level to be one of debug, info, notice, warning, error, \
                 critical, alert, emergency",
            );
        }
        // Only `debug` produces chatter today; the level bounds stderr verbosity.
        self.verbose = level == "debug";
        json!({ "jsonrpc": "2.0", "id": id, "result": {} })
    }

    fn log(&self, message: &str) {
        if self.verbose {
            eprintln!("[{SERVER_NAME}] {message}");
        }
    }
}

enum Outcome {
    Nothing,
    Reply(Value),
    Exit,
}

fn tool_failure(id: Value, error: &ToolError) -> Value {
    let payload = error.to_json();
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{ "type": "text", "text": render(&payload) }],
            "isError": true
        }
    })
}

fn render(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_owned())
}

fn rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}
