//! Brush loading: VBR package, ABR import, or a built-in preset.
//!
//! Every decoded brush keeps the exact `BrushDefinition` the kernel produced
//! (tip mask, dynamics, texture, dual tip, smoothing, wet, taper, outline,
//! airbrush). Nothing is reconstructed or approximated here — the only later
//! mutation is colour/opacity/mode, which the kernel documents as caller-owned.

use crate::error::{ToolError, ToolResult};
use paint_core::{BrushCatalog, BrushDefinition, BrushSettings};
use paint_task::CancellationToken;
use std::collections::BTreeMap;
use std::path::Path;

pub struct BrushEntry {
    pub id: String,
    pub label: String,
    pub source: String,
    pub definition: BrushDefinition,
    pub warnings: Vec<String>,
}

#[derive(Default)]
pub struct BrushLibrary {
    entries: BTreeMap<String, BrushEntry>,
    next_id: u32,
}

impl BrushLibrary {
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            next_id: 1,
        }
    }

    pub fn get(&self, id: &str) -> ToolResult<&BrushEntry> {
        self.entries.get(id).ok_or_else(|| {
            ToolError::not_found("brush_id", format!("brush {id} is not loaded"))
                .with_hint("call load_brush first; ids are not stable across server restarts")
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn insert(
        &mut self,
        label: String,
        source: String,
        definition: BrushDefinition,
        warnings: Vec<String>,
    ) -> String {
        let id = format!("brush-{}", self.next_id);
        self.next_id += 1;
        self.entries.insert(
            id.clone(),
            BrushEntry {
                id: id.clone(),
                label,
                source,
                definition,
                warnings,
            },
        );
        id
    }

    /// Built-in catalog preset (`round-pressure`, `round-fine`,
    /// `round-translucent`, `round-wide`).
    pub fn load_preset(&mut self, name: &str) -> ToolResult<String> {
        let catalog = BrushCatalog::default();
        let preset = catalog.preset(name).ok_or_else(|| {
            ToolError::not_found("preset", format!("unknown preset {name:?}")).with_details(
                serde_json::json!({
                    "accepted": catalog.ids(),
                    "note": "preset ids come from paint-core's built-in catalog"
                }),
            )
        })?;
        let settings: BrushSettings = preset.settings().clone();
        Ok(self.insert(
            preset.name().to_owned(),
            format!("preset:{name}"),
            settings.definition(),
            Vec::new(),
        ))
    }

    /// VBR (DrawVerse brush package) or ABR (Photoshop brush) file.
    pub fn load_file(&mut self, path: &Path) -> ToolResult<String> {
        let token = CancellationToken::default();
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();

        if extension == "abr" {
            return self.load_abr(path, &token);
        }
        if extension == "vbr" {
            return self.load_vbr(path, &token);
        }

        // Unknown extension: try VBR, then ABR, and report both outcomes.
        match self.load_vbr(path, &token) {
            Ok(id) => Ok(id),
            Err(vbr_error) => match self.load_abr(path, &token) {
                Ok(id) => Ok(id),
                Err(abr_error) => Err(ToolError::new(
                    crate::error::UNSUPPORTED,
                    "file is neither a readable VBR package nor a readable ABR brush set",
                )
                .with_details(serde_json::json!({
                    "field": "path",
                    "vbr_error": vbr_error.message,
                    "abr_error": abr_error.message,
                }))),
            },
        }
    }

    fn load_vbr(&mut self, path: &Path, token: &CancellationToken) -> ToolResult<String> {
        let package = paint_io::vbr::load(path, token)?;
        let preset = package.brushes.first().ok_or_else(|| {
            ToolError::new(
                crate::error::INVALID_STATE,
                "VBR package contains no brush presets",
            )
        })?;
        let mut warnings = Vec::new();
        if package.brushes.len() > 1 {
            warnings.push(format!(
                "package holds {} presets; only the first ({}) was loaded",
                package.brushes.len(),
                package.package_id
            ));
        }
        let definition = preset.parameters.definition();
        Ok(self.insert(
            format!("vbr:{}", path.display()),
            path.display().to_string(),
            definition,
            warnings,
        ))
    }

    fn load_abr(&mut self, path: &Path, token: &CancellationToken) -> ToolResult<String> {
        let batch = paint_io::abr_import::ImportBatch::read(
            path,
            paint_core::MAX_CATALOG_MASK_BYTES,
            token,
        )?;
        let presets = batch.presets();
        let preset = presets.first().ok_or_else(|| {
            ToolError::new(crate::error::INVALID_STATE, "ABR file contains no presets")
        })?;
        let mut warnings = Vec::new();
        if presets.len() > 1 {
            warnings.push(format!(
                "ABR holds {} presets; only the first ({}) was loaded",
                presets.len(),
                preset.name()
            ));
        }
        if preset.is_partial() {
            warnings.push(
                "ABR preset is partial: unsupported Photoshop fields were dropped by the importer"
                    .to_owned(),
            );
        }
        if batch.asset_count() > 0 {
            warnings.push(format!(
                "ABR carries {} binary assets; this bridge loads scalar brush parameters only",
                batch.asset_count()
            ));
        }
        let definition = preset.settings().definition();
        Ok(self.insert(
            format!("abr:{}", preset.name()),
            path.display().to_string(),
            definition,
            warnings,
        ))
    }
}
