//! `export` — the only durable write in this server.
//!
//! `paint_io::save` already commits atomically (temp file in the destination
//! directory → `sync_all` → rename). This tool adds the two things an agent
//! needs on top of that: a deterministic bounded retry for transient Windows
//! file locks, and a post-write verification that the file really landed with
//! the expected container signature.

use crate::color::Color;
use crate::error::{ToolError, ToolResult};
use crate::json::Args;
use crate::tools::{document_id_schema, Ctx, Tool};
use paint_io::{ExportOptions, Format};
use paint_task::CancellationToken;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

const DEFAULT_ATTEMPTS: u32 = 3;

pub fn tool() -> Tool {
    Tool {
        name: "export",
        description:
            "Flatten the document and write it to disk as png, jpeg, webp or ora. This is the \
                      ONLY durable operation: nothing is auto-saved before it. The write is atomic \
                      (temp file + fsync + rename) and retried on transient file locks; the result \
                      reports the verified byte count.",
        input_schema: schema,
        handler: run,
    }
}

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "format": {
                "type": "string",
                "enum": ["png", "jpeg", "webp", "ora"],
                "description": "png/jpeg/webp are flat rasters; ora keeps the layer stack editable."
            },
            "path": {
                "type": "string",
                "minLength": 1,
                "description": "Destination file. Relative paths resolve against --export-root when set, \
                                otherwise the server working directory. Parent directories are created."
            },
            "quality": {
                "type": "integer",
                "minimum": 1,
                "maximum": 100,
                "default": 90,
                "description": "Lossy quality for jpeg/webp; ignored by png/ora (kernel requires 1..=100)."
            },
            "background": {
                "type": ["string", "array"],
                "default": "#FFFFFFFF",
                "description": "sRGB backdrop used when flattening alpha for jpeg."
            },
            "max_attempts": {
                "type": "integer",
                "minimum": 1,
                "maximum": 5,
                "default": 3,
                "description": "Attempts for transient IO failures (sharing violations, interrupted \
                                syscalls). Hard failures are never retried."
            }
        },
        "required": ["document_id", "format", "path"],
        "additionalProperties": false
    })
}

fn run(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&[
        "document_id",
        "format",
        "path",
        "quality",
        "background",
        "max_attempts",
    ])?;
    let document_id = args.str("document_id")?.to_owned();
    let format = parse_format(args.str("format")?)?;
    let raw_path = args.str("path")?;
    let quality = args.opt_u32("quality", 1, 100, 90)? as u8;
    let background = match args.raw("background") {
        Some(value) => Color::parse(value, "background")?,
        None => Color::white(),
    };
    let attempts = args.opt_u32("max_attempts", 1, 5, DEFAULT_ATTEMPTS)?;

    let target = resolve_path(raw_path, ctx.limits.export_root.as_deref())?;

    ctx.progress.report(0, Some(3), "preparing export");
    let entry = ctx.doc(&document_id)?;
    let snapshot = entry.doc.snapshot();
    let active = entry.doc.active_layer();
    let (width, height) = entry.doc.dimensions();

    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            ToolError::from(error)
                .with_hint("the destination directory could not be created")
                .with_details(json!({ "path": parent.display().to_string() }))
        })?;
    }

    let options = ExportOptions {
        format,
        quality,
        background: background.linear_rgb(),
    };
    let existed = target.exists();
    ctx.checkpoint("export was cancelled before encoding")?;
    ctx.progress.report(1, Some(3), "encoding and writing");
    let written = write_with_retry(
        &target,
        &snapshot,
        active,
        options,
        attempts,
        ctx.cancel,
        ctx.progress,
    )?;
    let verified = verify_signature(&target, format)?;
    ctx.progress.report(3, Some(3), "verified on disk");

    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "format": label(format),
        "path": target.display().to_string(),
        "width": width,
        "height": height,
        "bytes": written.bytes,
        "attempts": written.attempts,
        "overwrote_existing": existed,
        "container": verified,
        "durable": true,
        "note": "write is atomic: temp file in the destination directory, fsync, then rename",
    }))
}

struct Written {
    bytes: u64,
    attempts: u32,
}

fn write_with_retry(
    path: &Path,
    snapshot: &paint_core::DocumentSnapshot,
    active: u64,
    options: ExportOptions,
    max_attempts: u32,
    cancel: &CancellationToken,
    progress: &dyn crate::call::ProgressSink,
) -> ToolResult<Written> {
    let mut last_error: Option<ToolError> = None;
    for attempt in 1..=max_attempts {
        // The caller's token reaches the encoder: `paint_io::save` checks it
        // before encoding and immediately before the persist (commit) step, so
        // a cancelled export never leaves a partial file behind.
        match paint_io::save(path, snapshot, active, options, cancel) {
            Err(paint_io::Error::Cancelled) => {
                return Err(ToolError::cancelled(
                    "export was cancelled before the commit point; no file was written",
                ))
            }
            Ok(()) => {
                let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                if bytes == 0 {
                    last_error = Some(
                        ToolError::new(crate::error::IO_ERROR, "export produced an empty file")
                            .retryable(),
                    );
                } else {
                    return Ok(Written {
                        bytes,
                        attempts: attempt,
                    });
                }
            }
            Err(error) => {
                let tool_error = ToolError::from(error);
                if !tool_error.retryable {
                    return Err(tool_error.with_details(json!({
                        "path": path.display().to_string(),
                        "attempt": attempt,
                    })));
                }
                last_error = Some(tool_error);
            }
        }
        progress.report(
            u64::from(attempt),
            Some(u64::from(max_attempts)),
            "export attempt failed, retrying",
        );
        if attempt < max_attempts {
            std::thread::sleep(backoff(attempt));
        }
    }
    Err(last_error
        .unwrap_or_else(|| ToolError::internal("export failed without an error"))
        .with_hint(format!(
            "gave up after {max_attempts} attempts; close any program holding the destination file"
        ))
        .with_details(json!({
            "path": path.display().to_string(),
            "attempts": max_attempts,
        })))
}

fn backoff(attempt: u32) -> Duration {
    Duration::from_millis(50 * u64::from(attempt))
}

/// Re-open the finished file and confirm the container signature matches the
/// requested format. Guards against an exporter writing a different container.
fn verify_signature(path: &Path, format: Format) -> ToolResult<&'static str> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut header = [0u8; 12];
    let read = file.read(&mut header)?;
    let details = json!({ "path": path.display().to_string(), "backends": "paint-io" });
    let ok = match format {
        Format::Png => {
            read >= 8 && header.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        }
        Format::Jpeg => read >= 3 && header.starts_with(&[0xFF, 0xD8, 0xFF]),
        Format::WebP => read >= 12 && &header[0..4] == b"RIFF" && &header[8..12] == b"WEBP",
        Format::OpenRaster => read >= 4 && header.starts_with(b"PK\x03\x04"),
    };
    if ok {
        Ok(label(format))
    } else {
        Err(ToolError::new(
            crate::error::IO_ERROR,
            "exported file does not carry the expected container signature",
        )
        .with_details(details))
    }
}

fn parse_format(value: &str) -> ToolResult<Format> {
    Ok(match value.to_ascii_lowercase().as_str() {
        "png" => Format::Png,
        "jpeg" | "jpg" => Format::Jpeg,
        "webp" => Format::WebP,
        "ora" | "openraster" => Format::OpenRaster,
        other => {
            return Err(ToolError::invalid(
                "format",
                format!("unsupported export format {other:?}"),
            )
            .with_details(json!({ "accepted": ["png", "jpeg", "webp", "ora"] })))
        }
    })
}

fn label(format: Format) -> &'static str {
    match format {
        Format::Png => "png",
        Format::Jpeg => "jpeg",
        Format::WebP => "webp",
        Format::OpenRaster => "ora",
    }
}

/// Resolve and sandbox the destination path.
fn resolve_path(raw: &str, root: Option<&Path>) -> ToolResult<PathBuf> {
    if raw.trim().is_empty() {
        return Err(ToolError::invalid("path", "path must not be empty"));
    }
    let requested = PathBuf::from(raw);
    if requested.is_dir() {
        return Err(ToolError::invalid(
            "path",
            "path is an existing directory; give a file name",
        ));
    }
    let resolved = if requested.is_absolute() {
        requested
    } else {
        match root {
            Some(root) => root.join(requested),
            None => std::env::current_dir()
                .map_err(|error| {
                    ToolError::from(error).with_hint("cannot read the working directory")
                })?
                .join(requested),
        }
    };

    if let Some(root) = root {
        let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        // Canonicalise the deepest existing ancestor so `..` cannot escape.
        let mut probe = resolved.clone();
        let mut suffix = Vec::new();
        while !probe.exists() {
            match (probe.file_name().map(|n| n.to_os_string()), probe.parent()) {
                (Some(name), Some(parent)) => {
                    suffix.push(name);
                    probe = parent.to_path_buf();
                }
                _ => break,
            }
        }
        let canonical = std::fs::canonicalize(&probe).unwrap_or(probe);
        let mut guarded = canonical;
        for part in suffix.iter().rev() {
            guarded.push(part);
        }
        if !guarded.starts_with(&root) {
            return Err(ToolError::invalid(
                "path",
                "export path escapes the configured --export-root",
            )
            .with_details(json!({
                "path": guarded.display().to_string(),
                "export_root": root.display().to_string(),
            })));
        }
    }
    Ok(resolved)
}

/// Shared entry point used by tests and the demo binary.
pub fn export_document(
    path: &Path,
    snapshot: &paint_core::DocumentSnapshot,
    active: u64,
    format: Format,
    quality: u8,
    max_attempts: u32,
) -> ToolResult<u64> {
    let options = ExportOptions {
        format,
        quality,
        background: [1.0, 1.0, 1.0],
    };
    let cancel = CancellationToken::default();
    let written = write_with_retry(
        path,
        snapshot,
        active,
        options,
        max_attempts,
        &cancel,
        &crate::call::NoProgress,
    )?;
    verify_signature(path, format)?;
    Ok(written.bytes)
}
