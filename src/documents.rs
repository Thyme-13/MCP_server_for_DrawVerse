//! In-memory document registry.
//!
//! Each document lives entirely inside the kernel (`paint_core::Document`) and
//! is reachable only from this process. Nothing here is persisted implicitly:
//! a crash loses every unsaved document. `export` is the only durable write.

use crate::color::Color;
use crate::error::{ToolError, ToolResult};
use paint_core::{Document, DocumentOptions, LayerId};
use paint_storage::ScratchSpace;
use paint_task::CancellationToken;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

/// `paint_core::document::tools::bucket::MAX_FILL_PIXELS` (4096 tiles × 4096 px).
/// A non-contiguous bucket pass refuses canvases above this, so a solid colour
/// background cannot be painted by the kernel beyond it.
pub const MAX_SOLID_BACKGROUND_PIXELS: u64 = 4096 * 4096;

/// Default ceiling for simultaneously open documents. Every document keeps its
/// own tile pool, history and scratch space, so this is the memory knob.
pub const DEFAULT_MAX_DOCUMENTS: usize = 8;

pub struct DocEntry {
    pub id: String,
    pub doc: Document,
    pub resolution_x: u32,
    pub resolution_y: u32,
    /// sRGB background as supplied, for bookkeeping in tool results.
    pub background: String,
    pub warnings: Vec<String>,
}

impl DocEntry {
    fn layer_or_err(&self, layer_id: u64) -> ToolResult<LayerId> {
        if self.doc.layer(layer_id).is_none() {
            return Err(ToolError::not_found(
                "layer_id",
                format!("layer {layer_id} does not exist in document {}", self.id),
            ));
        }
        Ok(layer_id)
    }

    /// Select a concrete pixel layer before a kernel command that needs one.
    pub fn activate_layer(&mut self, layer_id: Option<u64>) -> ToolResult<LayerId> {
        let id = match layer_id {
            Some(id) => self.layer_or_err(id)?,
            None => self.doc.active_layer(),
        };
        self.doc.set_active_layer(id)?;
        Ok(id)
    }

    pub fn active(&self) -> LayerId {
        self.doc.active_layer()
    }
}

pub struct Documents {
    entries: BTreeMap<String, DocEntry>,
    next_id: u32,
    max_documents: usize,
    /// Server-wide undo-command ceiling for new documents; `None` keeps the
    /// kernel default. A `create_document` argument overrides it per document.
    history_commands: Option<u32>,
    /// One scratch namespace per process: paged tiles and spilled history land
    /// here instead of in an unbounded anonymous allocation. Dropped with the
    /// registry, which removes the run directory.
    storage: Arc<ScratchSpace>,
}

/// What `close_document` reports before the kernel object is dropped.
pub struct ClosedDocument {
    pub width: u32,
    pub height: u32,
    pub layers: usize,
    pub tiles: usize,
    pub history_bytes: usize,
    pub undo: usize,
    pub redo: usize,
}

/// What `open_document` reports after importing a file.
pub struct OpenedDocument {
    pub id: String,
    pub width: u32,
    pub height: u32,
    pub layers: usize,
    pub format: &'static str,
}

impl Documents {
    pub fn new(storage: Arc<ScratchSpace>) -> Self {
        Self::with_limits(DEFAULT_MAX_DOCUMENTS, None, storage)
    }

    pub fn with_limits(
        max_documents: usize,
        history_commands: Option<u32>,
        storage: Arc<ScratchSpace>,
    ) -> Self {
        Self {
            entries: BTreeMap::new(),
            next_id: 1,
            max_documents: max_documents.max(1),
            history_commands,
            storage,
        }
    }

    /// Kernel options for a new document: the per-call override wins over the
    /// server default, and neither falls back on the kernel's own default (100
    /// commands, 64 MiB).
    fn document_options(&self, overridden: Option<u32>) -> DocumentOptions {
        let mut options = DocumentOptions::default();
        if let Some(commands) = overridden.or(self.history_commands) {
            options.max_history_commands = commands as usize;
        }
        options
    }

    pub fn storage(&self) -> &Arc<ScratchSpace> {
        &self.storage
    }

    pub fn max_documents(&self) -> usize {
        self.max_documents
    }

    /// Refuse a new document instead of growing without bound. Callers get a
    /// machine-readable hint pointing at `close_document`.
    fn ensure_capacity(&self) -> ToolResult<()> {
        if self.entries.len() >= self.max_documents {
            return Err(ToolError::new(
                crate::error::RESOURCE_LIMIT,
                format!(
                    "{} documents are already open; the server limit is {}",
                    self.entries.len(),
                    self.max_documents
                ),
            )
            .with_hint(
                "call close_document on a document you no longer need, or raise --max-documents",
            )
            .with_details(serde_json::json!({
                "open_documents": self.entries.len(),
                "max_documents": self.max_documents,
            })));
        }
        Ok(())
    }

    pub fn get(&self, id: &str) -> ToolResult<&DocEntry> {
        self.entries.get(id).ok_or_else(|| {
            ToolError::not_found("document_id", format!("document {id} does not exist")).with_hint(
                "create_document/open_document return the id; a closed document cannot be reused",
            )
        })
    }

    pub fn get_mut(&mut self, id: &str) -> ToolResult<&mut DocEntry> {
        self.entries.get_mut(id).ok_or_else(|| {
            ToolError::not_found("document_id", format!("document {id} does not exist"))
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn create(
        &mut self,
        width: u32,
        height: u32,
        background: Color,
        resolution_x: u32,
        resolution_y: u32,
        max_history_commands: Option<u32>,
    ) -> ToolResult<String> {
        self.ensure_capacity()?;
        let mut doc = Document::with_storage(
            width,
            height,
            self.document_options(max_history_commands),
            Arc::clone(&self.storage),
        )?;
        // Headless and deterministic: pin the CPU executor instead of letting a
        // GPU backend be selected. No graphics runtime is ever initialised.
        doc.set_compute_executor(Arc::new(paint_ops::Cpu))?;

        let mut warnings = Vec::new();
        let opaque_white = background.srgb[3] >= 1.0
            && background.srgb[0] >= 1.0
            && background.srgb[1] >= 1.0
            && background.srgb[2] >= 1.0;

        if opaque_white {
            doc.initialize_white_background()?;
        } else {
            let pixels = u64::from(width) * u64::from(height);
            if pixels > MAX_SOLID_BACKGROUND_PIXELS {
                return Err(ToolError::new(
                    crate::error::RESOURCE_LIMIT,
                    "a solid background colour needs a document of at most 4096x4096 pixels",
                )
                .with_hint("create the document with white background instead, then fill regions")
                .with_details(serde_json::json!({
                    "field": "background",
                    "pixels": pixels,
                    "kernel_limit": MAX_SOLID_BACKGROUND_PIXELS,
                })));
            }
            let color = background.pixel()?;
            doc.bucket_fill(paint_core::BucketFill {
                x: 0,
                y: 0,
                color,
                opacity: 1.0,
                tolerance: 255,
                antialias: false,
                contiguous: false,
                all_layers: false,
            })?;
            warnings.push(
                "a non-white background is a real bucket command on the base layer: it appears in \
                 the undo stack, unlike the constant-time white background"
                    .to_owned(),
            );
        }

        if resolution_x != resolution_y {
            warnings.push(
                "non-square resolution is recorded as document metadata only; the kernel stores no DPI"
                    .to_owned(),
            );
        }
        warnings.push(
            "resolution is bridge metadata only: the kernel and every exporter ignore DPI"
                .to_owned(),
        );

        let id = self.insert(
            doc,
            resolution_x,
            resolution_y,
            background_label(background),
            warnings,
        );
        Ok(id)
    }

    /// Import an existing PNG/JPEG/WebP/ORA into the registry. The kernel owns
    /// decoding; this only adds the capacity check and the bookkeeping.
    pub fn open(&mut self, path: &Path, token: &CancellationToken) -> ToolResult<OpenedDocument> {
        self.ensure_capacity()?;
        let (mut doc, format) = paint_io::load_with_storage(
            path,
            token,
            self.document_options(None),
            Arc::clone(&self.storage),
        )?;
        // Keep the imported document on the CPU path, same as newly created ones.
        doc.set_compute_executor(Arc::new(paint_ops::Cpu))?;

        let (width, height) = doc.dimensions();
        let layers = doc.layers().len();
        let label = format_label(format);
        let mut warnings = vec![
            "imported documents carry no DPI: the kernel stores none, so resolution defaults to 72"
                .to_owned(),
        ];
        if layers > 1 {
            warnings.push(format!(
                "{layers} layers imported; layer ids are kernel ids, not stable across reopen"
            ));
        }

        let id = self.insert(doc, 72, 72, "imported".to_owned(), warnings);
        Ok(OpenedDocument {
            id,
            width,
            height,
            layers,
            format: label,
        })
    }

    /// Drop a document and everything it holds (tiles, history, scratch space).
    /// This is the only way to release kernel memory under a live server.
    pub fn close(&mut self, id: &str) -> ToolResult<ClosedDocument> {
        let entry = self.entries.remove(id).ok_or_else(|| {
            ToolError::not_found("document_id", format!("document {id} does not exist"))
                .with_hint("the document was already closed, or the id belongs to another session")
        })?;
        let (width, height) = entry.doc.dimensions();
        let (undo, redo) = entry.doc.history_depth();
        let summary = ClosedDocument {
            width,
            height,
            layers: entry.doc.layers().len(),
            tiles: entry.doc.tile_count(),
            history_bytes: entry.doc.history_bytes(),
            undo,
            redo,
        };
        // `entry` (and its Document) drops here, before the response is built, so
        // the reported "remaining" count already reflects the release.
        drop(entry);
        Ok(summary)
    }

    fn insert(
        &mut self,
        doc: Document,
        resolution_x: u32,
        resolution_y: u32,
        background: String,
        warnings: Vec<String>,
    ) -> String {
        let id = format!("doc-{}", self.next_id);
        self.next_id += 1;
        self.entries.insert(
            id.clone(),
            DocEntry {
                id: id.clone(),
                doc,
                resolution_x,
                resolution_y,
                background,
                warnings,
            },
        );
        id
    }
}

fn background_label(background: Color) -> String {
    format!(
        "#{:02X}{:02X}{:02X}{:02X}",
        (background.srgb[0] * 255.0).round() as u8,
        (background.srgb[1] * 255.0).round() as u8,
        (background.srgb[2] * 255.0).round() as u8,
        (background.srgb[3] * 255.0).round() as u8,
    )
}

fn format_label(format: paint_io::Format) -> &'static str {
    match format {
        paint_io::Format::Png => "png",
        paint_io::Format::Jpeg => "jpeg",
        paint_io::Format::WebP => "webp",
        paint_io::Format::OpenRaster => "ora",
    }
}
