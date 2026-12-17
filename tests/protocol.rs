//! Protocol-level tests: these drive the real binary over stdio, so framing,
//! version negotiation, error responses and progress notifications are checked
//! the way an MCP client sees them rather than through the bridge facade.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

struct Client {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<Result<String, String>>,
}

impl Client {
    fn start(args: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_mcp-server-for-drawverse"))
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn the server binary");
        let stdin = child.stdin.take().expect("child stdin");
        let stdout = child.stdout.take().expect("child stdout");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                match line {
                    Ok(line) => {
                        if tx.send(Ok(line)).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = tx.send(Err(error.to_string()));
                        break;
                    }
                }
            }
        });
        Self {
            child,
            stdin,
            lines: rx,
        }
    }

    fn send(&mut self, frame: Value) {
        self.send_raw(&frame.to_string());
    }

    fn send_raw(&mut self, text: &str) {
        writeln!(self.stdin, "{text}").expect("write frame");
        self.stdin.flush().expect("flush stdin");
    }

    fn send_bytes(&mut self, bytes: &[u8]) {
        self.stdin.write_all(bytes).expect("write bytes");
        self.stdin.flush().expect("flush stdin");
    }

    fn recv(&mut self) -> Value {
        let line = self
            .lines
            .recv_timeout(Duration::from_secs(30))
            .expect("timed out waiting for a server frame")
            .expect("reading server stdout");
        serde_json::from_str(&line)
            .unwrap_or_else(|error| panic!("server frame is not JSON: {error}: {line}"))
    }

    fn request(&mut self, frame: Value) -> Value {
        let id = frame.get("id").cloned().expect("request carries an id");
        self.send(frame);
        loop {
            let reply = self.recv();
            if reply.get("id") == Some(&id) {
                return reply;
            }
        }
    }

    /// Poll for process exit while keeping stdin open.
    fn wait_for_exit(&mut self, timeout: Duration) -> std::process::ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().expect("poll child") {
                return status;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                panic!("server did not exit within {timeout:?} of the exit notification");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn tool_payload(response: &Value) -> Value {
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("missing text content in {response}"));
    serde_json::from_str(text).expect("tool payload must be JSON")
}

fn call_tool_collecting(
    client: &mut Client,
    id: u64,
    name: &str,
    arguments: Value,
    meta: Option<Value>,
) -> (Value, Vec<Value>) {
    let mut params = json!({ "name": name, "arguments": arguments });
    if let Some(meta) = meta {
        params["_meta"] = meta;
    }
    client.send(json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": params
    }));
    let mut notifications = Vec::new();
    loop {
        let frame = client.recv();
        if frame.get("id").and_then(Value::as_u64) == Some(id) {
            return (frame, notifications);
        }
        notifications.push(frame);
    }
}

fn call_tool(
    client: &mut Client,
    id: u64,
    name: &str,
    arguments: Value,
    meta: Option<Value>,
) -> Value {
    call_tool_collecting(client, id, name, arguments, meta).0
}

#[test]
fn initialize_negotiates_the_protocol_and_lists_every_tool() {
    let mut client = Client::start(&[]);
    let initialized = client.request(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "protocol-test", "version": "1.0" }
        }
    }));
    assert_eq!(initialized["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(
        initialized["result"]["serverInfo"]["name"],
        "mcp-server-for-drawverse"
    );
    assert!(initialized["result"]["capabilities"]["tools"].is_object());
    assert!(initialized["result"]["instructions"]
        .as_str()
        .unwrap()
        .contains("create_document"));

    // A notification has no id and must not produce a reply: if it did, the
    // next frame read would be that reply instead of the ping response.
    client.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    let ping = client.request(json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }));
    assert_eq!(ping["id"], 2);
    assert_eq!(ping["result"], json!({}));

    let listed = client.request(json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }));
    let tools = listed["result"]["tools"].as_array().expect("tools array");
    assert_eq!(tools.len(), 31);
    assert_eq!(listed["result"]["nextCursor"], Value::Null);

    // An unsupported version falls back to the newest one this server speaks.
    let fallback = client.request(json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "initialize",
        "params": { "protocolVersion": "1999-01-01" }
    }));
    assert_eq!(fallback["result"]["protocolVersion"], "2025-06-18");
}

#[test]
fn malformed_and_invalid_frames_get_json_rpc_errors_and_the_server_stays_up() {
    let mut client = Client::start(&[]);

    client.send_raw("{oops");
    let parse_error = client.recv();
    assert_eq!(parse_error["error"]["code"], -32700);
    assert_eq!(parse_error["id"], Value::Null);

    client.send(json!([{ "jsonrpc": "2.0", "id": 1, "method": "ping" }]));
    let batch = client.recv();
    assert_eq!(batch["error"]["code"], -32600);
    assert!(batch["error"]["message"]
        .as_str()
        .unwrap()
        .contains("batch"));

    client.send(json!({ "jsonrpc": "2.0", "id": 9 }));
    let missing_method = client.recv();
    assert_eq!(missing_method["id"], 9);
    assert_eq!(missing_method["error"]["code"], -32600);

    let unknown = client.request(json!({ "jsonrpc": "2.0", "id": 10, "method": "nope" }));
    assert_eq!(unknown["error"]["code"], -32601);

    let bad_level = client.request(json!({
        "jsonrpc": "2.0",
        "id": 11,
        "method": "logging/setLevel",
        "params": { "level": "loud" }
    }));
    assert_eq!(bad_level["error"]["code"], -32602);

    let ping = client.request(json!({ "jsonrpc": "2.0", "id": 12, "method": "ping" }));
    assert_eq!(ping["result"], json!({}));
}

#[test]
fn oversized_and_non_utf8_frames_are_rejected_without_killing_the_transport() {
    let mut client = Client::start(&["--max-frame-bytes", "512"]);

    let huge = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\",\"params\":{{\"pad\":\"{}\"}}}}",
        "x".repeat(2000)
    );
    client.send_raw(&huge);
    let rejected = client.recv();
    assert_eq!(rejected["error"]["code"], -32600);
    assert!(rejected["error"]["message"]
        .as_str()
        .unwrap()
        .contains("--max-frame-bytes"));

    // The connection stays usable after the rejection.
    let ping = client.request(json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }));
    assert_eq!(ping["result"], json!({}));

    client.send_bytes(b"\xff\xfe\n");
    let not_utf8 = client.recv();
    assert_eq!(not_utf8["error"]["code"], -32700);
    assert!(not_utf8["error"]["message"]
        .as_str()
        .unwrap()
        .contains("UTF-8"));

    let ping = client.request(json!({ "jsonrpc": "2.0", "id": 3, "method": "ping" }));
    assert_eq!(ping["result"], json!({}));
}

#[test]
fn tool_failures_are_is_error_results_and_stroke_emits_progress_notifications() {
    let mut client = Client::start(&[]);
    client.request(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": "2025-06-18" }
    }));

    let doc = call_tool(
        &mut client,
        2,
        "create_document",
        json!({ "width": 96, "height": 64 }),
        None,
    );
    let doc_id = tool_payload(&doc)["document_id"]
        .as_str()
        .expect("document id")
        .to_owned();
    let brush = call_tool(
        &mut client,
        3,
        "load_brush",
        json!({ "preset": "round-fine" }),
        None,
    );
    let brush_id = tool_payload(&brush)["brush_id"]
        .as_str()
        .expect("brush id")
        .to_owned();

    // Tool failures stay successful JSON-RPC responses carrying isError, so a
    // client reads the machine code instead of an RPC error.
    let bad = call_tool(&mut client, 4, "no_such_tool", json!({}), None);
    assert!(
        bad.get("error").is_none(),
        "no RPC error for a tool failure"
    );
    assert_eq!(bad["result"]["isError"], true);
    assert_eq!(tool_payload(&bad)["code"], "NOT_FOUND");

    let points: Vec<Value> = (0..200)
        .map(|index| json!({ "x": 8.0 + index as f64 * 0.4, "y": 32.0 }))
        .collect();
    let (response, notifications) = call_tool_collecting(
        &mut client,
        5,
        "stroke",
        json!({ "document_id": doc_id, "brush_id": brush_id, "points": points }),
        Some(json!({ "progressToken": "stroke-1" })),
    );
    let payload = tool_payload(&response);
    assert_eq!(payload["changed"], true);
    assert_eq!(payload["brush"]["diameter_px"], 6.0);

    let progress: Vec<&Value> = notifications
        .iter()
        .filter(|frame| frame["method"] == "notifications/progress")
        .collect();
    assert!(
        !progress.is_empty(),
        "stroke must emit progress when the request carries a token"
    );
    assert!(progress
        .iter()
        .all(|frame| frame["params"]["progressToken"] == "stroke-1"));
    let last = progress.last().expect("at least one progress frame");
    assert_eq!(last["params"]["progress"], 200.0);
    assert_eq!(last["params"]["message"], "stroke committed");
}

#[test]
fn exit_notification_ends_the_process_without_closing_stdin() {
    let mut client = Client::start(&[]);
    let initialized = client.request(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": "2025-06-18" }
    }));
    assert_eq!(initialized["result"]["protocolVersion"], "2025-06-18");

    client.send(json!({ "jsonrpc": "2.0", "method": "exit" }));
    // stdin stays open on purpose: the server has to end the process itself
    // rather than waiting for EOF on the pipe.
    let status = client.wait_for_exit(Duration::from_secs(10));
    assert!(
        status.success(),
        "a clean exit status is expected after the exit notification, got {status:?}"
    );
}
