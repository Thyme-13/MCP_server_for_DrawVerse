//! Minimal Model Context Protocol server over stdio.
//!
//! Transport: newline-delimited JSON-RPC 2.0 on stdin/stdout, exactly what the
//! MCP stdio transport specifies. stdout carries protocol frames only; all
//! diagnostics go to stderr.
//!
//! Implemented surface: `initialize`, `notifications/initialized`, `ping`,
//! `tools/list`, `tools/call`, `notifications/cancelled`, `logging/setLevel`,
//! `exit`. Tool failures are returned as successful RPC responses with
//! `isError: true` so clients can read the machine code.
//!
//! # Why three threads
//!
//! A single loop that executed tools inline would stop answering while a large
//! export or a 100k-point stroke ran, and could never observe
//! `notifications/cancelled` — the very message meant to stop that work. So:
//!
//! - the **reader** thread only parses stdin lines into the event channel;
//! - the **worker** thread owns the `Bridge` and executes one tool at a time
//!   (the kernel is `&mut`, so tool calls are serial by design);
//! - the **main** thread multiplexes both, so `ping`, `tools/list` and
//!   cancellation keep working while a tool is running, and forwards
//!   `notifications/progress` frames as they are produced.

use crate::bridge::Bridge;
use crate::call::ProgressSink;
use crate::error::ToolError;
use paint_task::CancellationToken;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const SERVER_NAME: &str = "mcp-server-for-drawverse";
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Newest first; the client's requested version is echoed when supported.
pub const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
/// Minimum gap between two progress notifications for the same request.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
/// Default cap on one stdin JSON-RPC frame. A 100k-point `stroke` is a few
/// megabytes; 64 MiB leaves room for it while bounding a runaway line.
pub const DEFAULT_MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;
/// Smallest accepted `--max-frame-bytes`; a `ping` frame is far below this.
pub const MIN_FRAME_BYTES: usize = 256;

pub struct McpServer {
    bridge: Bridge,
    verbose: bool,
    max_frame_bytes: usize,
}

/// Protocol-side state. Kept separate from the bridge so the bridge can move to
/// the worker thread while the main thread keeps answering requests.
struct Protocol {
    verbose: bool,
    /// `tools/list` payload, built once: the registry is static, and the bridge
    /// itself lives on the worker thread.
    tools: Value,
}

/// Everything the transport and the worker exchange.
enum Inbound {
    Frame(Frame),
    Eof,
    Worker(WorkerEvent),
}

/// One stdin line as classified by the reader thread, before JSON parsing.
enum Frame {
    Text(String),
    /// The line exceeded the limit and was drained without being buffered.
    TooLarge {
        limit: usize,
    },
    NotUtf8,
}

enum WorkerEvent {
    Progress {
        token: Value,
        progress: f64,
        total: Option<f64>,
        message: String,
    },
    Done {
        id: Value,
        result: Result<Value, ToolError>,
    },
}

struct Job {
    id: Value,
    name: String,
    arguments: Option<Value>,
    cancel: CancellationToken,
    progress_token: Option<Value>,
}

/// Forwards a tool's progress into the event channel, throttled to
/// `PROGRESS_INTERVAL` except for the final update of a known total.
struct ChannelProgress {
    tx: Sender<Inbound>,
    token: Value,
    last: Mutex<Instant>,
}

impl ProgressSink for ChannelProgress {
    fn report(&self, done: u64, total: Option<u64>, message: &str) {
        let final_step = total.is_some_and(|total| done >= total);
        if !final_step {
            let mut last = self
                .last
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if last.elapsed() < PROGRESS_INTERVAL {
                return;
            }
            *last = Instant::now();
        }
        let _ = self.tx.send(Inbound::Worker(WorkerEvent::Progress {
            token: self.token.clone(),
            progress: done as f64,
            total: total.map(|total| total as f64),
            message: message.to_owned(),
        }));
    }
}

impl McpServer {
    pub fn new(bridge: Bridge, verbose: bool) -> Self {
        Self {
            bridge,
            verbose,
            max_frame_bytes: DEFAULT_MAX_FRAME_BYTES,
        }
    }

    /// Upper bound on one stdin frame; values below `MIN_FRAME_BYTES` are
    /// raised to it so the transport can always carry a small request.
    pub fn with_max_frame_bytes(mut self, max_frame_bytes: usize) -> Self {
        self.max_frame_bytes = max_frame_bytes.max(MIN_FRAME_BYTES);
        self
    }

    pub fn run(self) -> io::Result<()> {
        let McpServer {
            bridge,
            verbose,
            max_frame_bytes,
        } = self;
        let mut protocol = Protocol {
            verbose,
            tools: bridge.list_tools(),
        };
        let (tx, rx) = mpsc::channel::<Inbound>();
        let (job_tx, job_rx) = mpsc::channel::<Job>();

        spawn_reader(tx.clone(), max_frame_bytes);

        let worker_tx = tx.clone();
        let worker_verbose = verbose;
        std::thread::Builder::new()
            .name("drawverse-worker".to_owned())
            .spawn(move || worker_loop(bridge, job_rx, worker_tx, worker_verbose))?;

        // The main thread only receives. Dropping the original sender lets the
        // channel close once the reader and the worker are both finished; a
        // stray clone here would keep `recv` blocked forever at shutdown.
        drop(tx);

        let stdout = io::stdout();
        let mut out = stdout.lock();
        let mut pending: HashMap<String, CancellationToken> = HashMap::new();
        let mut job_tx = Some(job_tx);
        let mut closing = false;

        while let Ok(event) = rx.recv() {
            match event {
                Inbound::Frame(frame) => {
                    if closing {
                        continue;
                    }
                    match frame {
                        Frame::Text(line) => {
                            let sender = job_tx.as_ref().expect("sender lives until closing");
                            match protocol.dispatch(&line, sender, &mut pending) {
                                Action::Nothing => {}
                                Action::Reply(reply) => write_frame(&mut out, &reply)?,
                                Action::Exit => {
                                    // `exit` ends the session: leave the receive loop so
                                    // `run` returns and the process ends on its own. Waiting
                                    // for stdin EOF would hang whenever the client keeps the
                                    // pipe open; the detached reader and worker threads are
                                    // torn down with the process.
                                    return Ok(());
                                }
                            }
                        }
                        Frame::TooLarge { limit } => {
                            let reply = rpc_error(
                                Value::Null,
                                -32600,
                                &format!("frame exceeds --max-frame-bytes ({limit} bytes)"),
                            );
                            write_frame(&mut out, &reply)?;
                        }
                        Frame::NotUtf8 => {
                            let reply = rpc_error(
                                Value::Null,
                                -32700,
                                "parse error: frame is not valid UTF-8",
                            );
                            write_frame(&mut out, &reply)?;
                        }
                    }
                }
                Inbound::Eof => {
                    closing = true;
                    // Dropping the sender lets the worker finish the job it is
                    // running and then exit, which closes the channel.
                    job_tx = None;
                }
                Inbound::Worker(WorkerEvent::Progress {
                    token,
                    progress,
                    total,
                    message,
                }) => {
                    let mut params = json!({ "progressToken": token, "progress": progress });
                    if let Some(total) = total {
                        params["total"] = json!(total);
                    }
                    if !message.is_empty() {
                        params["message"] = json!(message);
                    }
                    write_frame(
                        &mut out,
                        &json!({
                            "jsonrpc": "2.0",
                            "method": "notifications/progress",
                            "params": params
                        }),
                    )?;
                }
                Inbound::Worker(WorkerEvent::Done { id, result }) => {
                    pending.remove(&id_key(&id));
                    let reply = match result {
                        Ok(value) => tool_success(id, value),
                        Err(error) => tool_failure(id, &error),
                    };
                    write_frame(&mut out, &reply)?;
                }
            }
        }
        Ok(())
    }
}

impl Protocol {
    fn dispatch(
        &mut self,
        line: &str,
        jobs: &Sender<Job>,
        pending: &mut HashMap<String, CancellationToken>,
    ) -> Action {
        let message: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(error) => {
                self.log(&format!("parse error: {error}"));
                return Action::Reply(rpc_error(Value::Null, -32700, "parse error"));
            }
        };
        if message.is_array() {
            return Action::Reply(rpc_error(
                Value::Null,
                -32600,
                "batch requests are not supported by this server",
            ));
        }
        let Some(object) = message.as_object() else {
            return Action::Reply(rpc_error(Value::Null, -32600, "invalid request"));
        };

        let id = object.get("id").cloned();
        let method = object.get("method").and_then(Value::as_str);
        let params = object.get("params").cloned().unwrap_or(Value::Null);

        let Some(method) = method else {
            return match id {
                Some(id) => Action::Reply(rpc_error(id, -32600, "missing method")),
                None => Action::Nothing,
            };
        };

        // Notification: no id, no response (not even on failure).
        let Some(id) = id else {
            match method {
                "notifications/initialized" => self.log("client initialised"),
                "notifications/cancelled" => self.cancel(&params, pending),
                "exit" => return Action::Exit,
                other => self.log(&format!("ignoring notification {other}")),
            }
            return Action::Nothing;
        };

        match method {
            "initialize" => Action::Reply(self.initialize(id, &params)),
            "ping" => Action::Reply(json!({ "jsonrpc": "2.0", "id": id, "result": {} })),
            // The `logging` capability is advertised only because this method is
            // implemented; an advertised-but-missing method is a spec violation.
            "logging/setLevel" => Action::Reply(self.set_log_level(id, &params)),
            "tools/list" => {
                let mut result = self.tools.clone();
                result["nextCursor"] = Value::Null;
                Action::Reply(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
            }
            "tools/call" => dispatch_tool(id, &params, jobs, pending),
            other => Action::Reply(rpc_error(id, -32601, &format!("method not found: {other}"))),
        }
    }

    /// `notifications/cancelled`: flip the token of a request that is running or
    /// queued. No response is sent; the tool reports `CANCELLED` under its own
    /// request id when it reaches a safe point.
    fn cancel(&self, params: &Value, pending: &mut HashMap<String, CancellationToken>) {
        let Some(request_id) = params.get("requestId") else {
            self.log("cancelled notification without requestId");
            return;
        };
        match pending.get(&id_key(request_id)) {
            Some(token) => {
                token.cancel();
                self.log(&format!("cancelled request {request_id}"));
            }
            None => self.log(&format!("no pending request {request_id} to cancel")),
        }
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
                                 load_brush -> stroke/fill/selection_* -> preview (to look) -> \
                                 export (to keep). Nothing is saved unless you call export, and a \
                                 crash loses every unsaved document. Long tools honour \
                                 notifications/cancelled and report notifications/progress when the \
                                 request carries a progressToken. Experimental: not for unattended \
                                 work on important artwork."
            }
        })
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

enum Action {
    Nothing,
    Reply(Value),
    Exit,
}

/// Queue a `tools/call` for the worker and answer nothing right away: the reply
/// is written when the worker reports the result.
fn dispatch_tool(
    id: Value,
    params: &Value,
    jobs: &Sender<Job>,
    pending: &mut HashMap<String, CancellationToken>,
) -> Action {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return Action::Reply(rpc_error(id, -32602, "tools/call requires a string `name`"));
    };
    let cancel = CancellationToken::default();
    let progress_token = params
        .get("_meta")
        .and_then(|meta| meta.get("progressToken"))
        .cloned();
    pending.insert(id_key(&id), cancel.clone());
    let job = Job {
        id: id.clone(),
        name: name.to_owned(),
        arguments: params.get("arguments").cloned(),
        cancel,
        progress_token,
    };
    match jobs.send(job) {
        Ok(()) => Action::Nothing,
        Err(_) => Action::Reply(rpc_error(
            id,
            -32603,
            "the tool worker is no longer running",
        )),
    }
}

fn spawn_reader(tx: Sender<Inbound>, max_frame_bytes: usize) {
    std::thread::Builder::new()
        .name("drawverse-reader".to_owned())
        .spawn(move || {
            let stdin = io::stdin();
            let mut lock = stdin.lock();
            loop {
                match read_frame(&mut lock, max_frame_bytes) {
                    Ok(ReadOutcome::Eof) => break,
                    Ok(ReadOutcome::Frame(bytes)) => {
                        let frame = match String::from_utf8(bytes) {
                            Ok(text) => Frame::Text(text),
                            Err(_) => Frame::NotUtf8,
                        };
                        if tx.send(Inbound::Frame(frame)).is_err() {
                            return;
                        }
                    }
                    Ok(ReadOutcome::TooLarge) => {
                        let frame = Frame::TooLarge {
                            limit: max_frame_bytes,
                        };
                        if tx.send(Inbound::Frame(frame)).is_err() {
                            return;
                        }
                    }
                    Err(error) => {
                        eprintln!("[{SERVER_NAME}] stdin read failed: {error}");
                        break;
                    }
                }
            }
            let _ = tx.send(Inbound::Eof);
        })
        .expect("stdin reader thread");
}

enum ReadOutcome {
    Frame(Vec<u8>),
    TooLarge,
    Eof,
}

/// Read one newline-delimited frame without ever buffering more than `limit`
/// bytes. Once a line crosses the limit the rest of that line is consumed and
/// discarded piece by piece, so the next frame still starts at the next line
/// and the reader never allocates for an oversized one.
fn read_frame(reader: &mut impl BufRead, limit: usize) -> io::Result<ReadOutcome> {
    let mut frame: Vec<u8> = Vec::new();
    let mut oversized = false;
    let mut saw_any = false;
    loop {
        let available = match reader.fill_buf() {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if available.is_empty() {
            if !saw_any {
                return Ok(ReadOutcome::Eof);
            }
            return Ok(if oversized {
                ReadOutcome::TooLarge
            } else {
                ReadOutcome::Frame(frame)
            });
        }
        let (chunk_len, finished) = match available.iter().position(|byte| *byte == b'\n') {
            Some(index) => (index, true),
            None => (available.len(), false),
        };
        saw_any = true;
        if !oversized {
            if frame.len() + chunk_len > limit {
                oversized = true;
                frame = Vec::new();
            } else {
                frame.extend_from_slice(&available[..chunk_len]);
            }
        }
        reader.consume(chunk_len + usize::from(finished));
        if finished {
            return Ok(if oversized {
                ReadOutcome::TooLarge
            } else {
                ReadOutcome::Frame(frame)
            });
        }
    }
}

fn worker_loop(mut bridge: Bridge, jobs: Receiver<Job>, tx: Sender<Inbound>, verbose: bool) {
    while let Ok(job) = jobs.recv() {
        let sink: Box<dyn ProgressSink> = match job.progress_token.clone() {
            Some(token) => Box::new(ChannelProgress {
                tx: tx.clone(),
                token,
                last: Mutex::new(Instant::now() - PROGRESS_INTERVAL),
            }),
            None => Box::new(crate::call::NoProgress),
        };
        if verbose {
            eprintln!("[{SERVER_NAME}] tools/call {} (running)", job.name);
        }
        let result = bridge.call_tool_with(
            &job.name,
            job.arguments.as_ref(),
            &job.cancel,
            sink.as_ref(),
        );
        if verbose {
            match &result {
                Ok(_) => eprintln!("[{SERVER_NAME}] tools/call {} (done)", job.name),
                Err(error) => eprintln!("[{SERVER_NAME}] tools/call {} failed: {error}", job.name),
            }
        }
        if tx
            .send(Inbound::Worker(WorkerEvent::Done { id: job.id, result }))
            .is_err()
        {
            return;
        }
    }
}

fn write_frame(out: &mut impl Write, frame: &Value) -> io::Result<()> {
    let text = serde_json::to_string(frame)
        .unwrap_or_else(|_| "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32603,\"message\":\"serialize failure\"}}".to_owned());
    out.write_all(text.as_bytes())?;
    out.write_all(b"\n")?;
    out.flush()
}

/// Response for a successful tool call. A payload that carries an `image` block
/// (see the `preview` tool) becomes a text summary plus a real MCP image content
/// block; the base64 payload is not repeated inside the text.
fn tool_success(id: Value, mut value: Value) -> Value {
    let image = value
        .as_object_mut()
        .and_then(|object| object.remove("image"));
    let mut content = vec![json!({ "type": "text", "text": render(&value) })];
    if let Some(Value::Object(image)) = image {
        if let (Some(mime_type), Some(data)) = (
            image.get("mimeType").and_then(Value::as_str),
            image.get("data").and_then(Value::as_str),
        ) {
            content.push(json!({
                "type": "image",
                "mimeType": mime_type,
                "data": data
            }));
        }
    }
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "content": content, "isError": false }
    })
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

/// Stable key for a JSON-RPC id, so a cancellation can find its request.
fn id_key(id: &Value) -> String {
    serde_json::to_string(id).unwrap_or_else(|_| "null".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    enum Seen {
        Frame(String),
        TooLarge,
        Eof,
    }

    fn read_all(input: &[u8], limit: usize) -> Vec<Seen> {
        let mut reader = input;
        let mut seen = Vec::new();
        loop {
            match read_frame(&mut reader, limit).expect("read frame") {
                ReadOutcome::Eof => {
                    seen.push(Seen::Eof);
                    return seen;
                }
                ReadOutcome::TooLarge => seen.push(Seen::TooLarge),
                ReadOutcome::Frame(bytes) => {
                    seen.push(Seen::Frame(String::from_utf8(bytes).expect("utf8 frame")))
                }
            }
        }
    }

    #[test]
    fn frames_are_split_on_newlines_and_the_last_one_may_lack_one() {
        assert_eq!(
            read_all(b"one\ntwo\nthree", 64),
            vec![
                Seen::Frame("one".into()),
                Seen::Frame("two".into()),
                Seen::Frame("three".into()),
                Seen::Eof,
            ]
        );
        assert_eq!(read_all(b"", 64), vec![Seen::Eof]);
        assert_eq!(
            read_all(b"\n", 64),
            vec![Seen::Frame(String::new()), Seen::Eof]
        );
    }

    #[test]
    fn a_frame_at_the_limit_is_kept_and_one_byte_more_is_not() {
        assert_eq!(
            read_all(b"abc\ndefg\n", 3),
            vec![Seen::Frame("abc".into()), Seen::TooLarge, Seen::Eof,]
        );
    }

    #[test]
    fn an_oversized_frame_is_drained_without_losing_the_next_one() {
        let input = b"ab\nabcdefghijkl\nxy\n";
        assert_eq!(
            read_all(input, 4),
            vec![
                Seen::Frame("ab".into()),
                Seen::TooLarge,
                Seen::Frame("xy".into()),
                Seen::Eof,
            ]
        );
        // An oversized final frame without a trailing newline is still reported
        // once at EOF instead of being dropped silently.
        assert_eq!(read_all(b"0123456789", 4), vec![Seen::TooLarge, Seen::Eof]);
    }
}
