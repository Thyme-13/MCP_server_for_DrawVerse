//! Transport-agnostic bridge facade.
//!
//! `Bridge` is what both the stdio MCP server and the demo binary drive, so the
//! demo exercises the exact code path an MCP client would hit (schema, argument
//! validation, kernel calls, error mapping).

use crate::brushes::BrushLibrary;
use crate::documents::Documents;
use crate::error::{ToolError, ToolResult};
use crate::json::Args;
use crate::tools::{self, Ctx, Limits};
use serde_json::{json, Value};

pub struct Bridge {
    docs: Documents,
    brushes: BrushLibrary,
    limits: Limits,
}

impl Bridge {
    pub fn new(limits: Limits) -> Self {
        let docs = Documents::with_limit(limits.max_documents);
        Self {
            docs,
            brushes: BrushLibrary::new(),
            limits,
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

    pub fn call_tool(&mut self, name: &str, arguments: Option<&Value>) -> ToolResult<Value> {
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
        };
        (tool.handler)(&mut ctx, args)
    }
}
