//! `mcp-server-for-drawverse` — a standalone, headless stdio MCP server that drives the
//! DrawVerse painting kernel.
//!
//! Design constraints (enforced by construction):
//! * It links the kernel crates as libraries; no kernel or UI source is touched.
//! * It never creates a Qt object, a QML engine, a window or a GPU device.
//!   `paint-ffi` is pulled in without its `gpu` feature, and the document
//!   executor is pinned to `paint_ops::Cpu`.
//! * Every mutation goes through the documented `paint_core::Document` API.

pub mod base64;
pub mod blend;
pub mod bridge;
pub mod brushes;
pub mod call;
pub mod color;
pub mod documents;
pub mod error;
pub mod json;
pub mod mcp;
pub mod tools;

pub use bridge::Bridge;
pub use call::{NoProgress, ProgressSink};
pub use error::{ToolError, ToolResult};
/// Re-exported so an embedder can drive cancellation without naming the kernel.
pub use paint_task::CancellationToken;
pub use tools::Limits;

/// Kernel versions this build linked against, surfaced by `document_info`.
pub fn kernel_abi() -> String {
    format!(
        "{}.{}",
        paint_ffi::PAINT_ABI_MAJOR,
        paint_ffi::PAINT_ABI_MINOR
    )
}
