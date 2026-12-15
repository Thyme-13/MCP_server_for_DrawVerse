//! Transport-agnostic bridge facade.
//!
//! `Bridge` is what both the stdio MCP server and the demo binary drive, so the
//! demo exercises the exact code path an MCP client would hit (schema, argument
//! validation, kernel calls, error mapping).
//!
//! Two execution concerns live here as well:
//!
//! - **Scratch budget.** One `paint_storage::ScratchSpace` is created for the
//!   process and handed to every kernel document, so paged tiles and spilled
//!   history go to a named, budgeted namespace instead of anonymous memory.
//! - **Cancellation and progress.** `call_tool_with` threads a per-request
//!   token and a progress sink into every handler; the plain `call_tool` keeps
//!   the simple signature for tests and the demo.

use crate::brushes::BrushLibrary;
use crate::call::{never_cancelled, NoProgress, ProgressSink};
use crate::documents::Documents;
use crate::error::{ToolError, ToolResult};
use crate::json::Args;
use crate::tools::{self, Ctx, Limits};
use paint_storage::{Config, ScratchSpace};
use paint_task::CancellationToken;
use serde_json::{json, Value};
use std::sync::Arc;

/// `paint_storage::Config::default().min_free_bytes` (512 MiB).
pub const DEFAULT_SCRATCH_MIN_FREE_BYTES: u64 = 512 * 1024 * 1024;

pub struct Bridge {
    docs: Documents,
    brushes: BrushLibrary,
    limits: Limits,
    scratch: Arc<ScratchSpace>,
}

impl Bridge {
    pub fn new(limits: Limits) -> Self {
        let scratch = ScratchSpace::new(Config {
            directory: limits
                .scratch_dir
                .clone()
                .unwrap_or_else(std::env::temp_dir),
            min_free_bytes: limits.scratch_min_free_bytes,
        });
        let docs = Documents::with_limits(
            limits.max_documents,
            limits.history_commands,
            Arc::clone(&scratch),
        );
        Self {
            docs,
            brushes: BrushLibrary::new(),
            limits,
            scratch,
        }
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    pub fn document_count(&self) -> usize {
        self.docs.len()
    }

    pub fn brush_count(&self) -> usize {
        self.brushes.len()
    }

    /// Current scratch namespace and free space, for `document_info`.
    pub fn scratch_report(&self) -> Value {
        match self.scratch.inspect() {
            Ok(report) => json!({
                        "directory": report.directory.display().to_string(),
                        "available_bytes": report.available_bytes,
                        "min_free_bytes": self.limits.scratch_min_free_bytes,
                        "run_active": true,
                        "swept_runs": report.removed_runs,
            }),
            Err(error) => json!({
                "directory": self
                    .limits
                    .scratch_dir
                    .clone()
                    .unwrap_or_else(std::env::temp_dir)
                    .display()
                    .to_string(),
                "available_bytes": Value::Null,
                "min_free_bytes": self.limits.scratch_min_free_bytes,
                "error": error.to_string(),
            }),
        }
    }

    /// `tools/list` payload.
    pub fn list_tools(&self) -> Value {
        let tools: Vec<Value> = tools::tools()
            .iter()
            .map(|tool| {
                json!({
                    "name": tool.name,
                    "description": tool.description,
                    "inputSchema": (tool.input_schema)(),
                })
            })
            .collect();
        json!({ "tools": tools })
    }

    /// Call without cancellation or progress; used by tests, `--self-check` and
    /// the example.
    pub fn call_tool(&mut self, name: &str, arguments: Option<&Value>) -> ToolResult<Value> {
        let cancel = never_cancelled();
        self.call_tool_with(name, arguments, &cancel, &NoProgress)
    }

    pub fn call_tool_with(
        &mut self,
        name: &str,
        arguments: Option<&Value>,
        cancel: &CancellationToken,
        progress: &dyn ProgressSink,
    ) -> ToolResult<Value> {
        let registry = tools::tools();
        let tool = registry
            .iter()
            .find(|tool| tool.name == name)
            .ok_or_else(|| {
                ToolError::not_found("name", format!("unknown tool {name:?}")).with_details(json!({
                    "available": registry.iter().map(|t| t.name).collect::<Vec<_>>()
                }))
            })?;
        let args = Args::new(arguments)?;
        let mut ctx = Ctx {
            docs: &mut self.docs,
            brushes: &mut self.brushes,
            limits: &self.limits,
            cancel,
            progress,
        };
        (tool.handler)(&mut ctx, args)
    }
}
