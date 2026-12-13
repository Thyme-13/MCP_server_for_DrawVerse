//! Blend-mode vocabulary.
//!
//! The IDs are not invented here: they are the stable ABI IDs documented in
//! `contracts/ffi/abi.md` ("blend_mode 稳定 ID: 0 Normal ... 26 Luminosity")
//! and matched by `paint_core::BlendMode::from_id` / the `BlendMode` enum in
//! `core/crates/paint-core/src/layers/appearance.rs`.
//!
//! ID 27 (`PassThrough`) is group-only in the ABI and is therefore not part of
//! the 27 layer modes offered by `add_layer` / `set_blend`.

use crate::error::{ToolError, ToolResult};
use paint_core::BlendMode;
use serde_json::Value;

/// `(id, kebab-case name, canonical kernel variant)`, ids 0..=26.
pub const LAYER_MODES: [(u32, &str, &str); 27] = [
    (0, "normal", "Normal"),
    (1, "dissolve", "Dissolve"),
    (2, "darken", "Darken"),
    (3, "multiply", "Multiply"),
    (4, "color-burn", "ColorBurn"),
    (5, "linear-burn", "LinearBurn"),
    (6, "darker-color", "DarkerColor"),
    (7, "lighten", "Lighten"),
    (8, "screen", "Screen"),
    (9, "color-dodge", "ColorDodge"),
    (10, "linear-dodge", "LinearDodge"),
    (11, "lighter-color", "LighterColor"),
    (12, "overlay", "Overlay"),
    (13, "soft-light", "SoftLight"),
    (14, "hard-light", "HardLight"),
    (15, "vivid-light", "VividLight"),
    (16, "linear-light", "LinearLight"),
    (17, "pin-light", "PinLight"),
    (18, "hard-mix", "HardMix"),
    (19, "difference", "Difference"),
    (20, "exclusion", "Exclusion"),
    (21, "subtract", "Subtract"),
    (22, "divide", "Divide"),
    (23, "hue", "Hue"),
    (24, "saturation", "Saturation"),
    (25, "color", "Color"),
    (26, "luminosity", "Luminosity"),
];

pub const PASS_THROUGH_ID: u32 = 27;

/// Accepts the numeric ABI id or a name (`"multiply"`, `"ColorBurn"`).
pub fn parse(value: &Value, field: &str) -> ToolResult<BlendMode> {
    let id = match value {
        Value::Number(number) => {
            let id = number.as_u64().ok_or_else(|| {
                ToolError::invalid(field, "blend id must be a non-negative integer")
            })?;
            if id > u64::from(PASS_THROUGH_ID) {
                return Err(unknown_mode(field));
            }
            id as u32
        }
        Value::String(name) => {
            let requested = normalize(name);
            match LAYER_MODES.iter().find(|(_, kebab, canonical)| {
                normalize(kebab) == requested || normalize(canonical) == requested
            }) {
                Some((id, _, _)) => *id,
                None if requested == "passthrough" => PASS_THROUGH_ID,
                None => return Err(unknown_mode(field)),
            }
        }
        _ => {
            return Err(ToolError::invalid(
                field,
                "blend mode must be an ABI id (0..26) or a mode name such as \"multiply\"",
            ))
        }
    };
    if id == PASS_THROUGH_ID {
        return Err(ToolError::new(
            crate::error::UNSUPPORTED,
            "blend mode 27 (PassThrough) only applies to group nodes",
        )
        .with_hint("this experimental bridge does not expose group creation; use 0..26")
        .with_details(serde_json::json!({ "field": field })));
    }
    BlendMode::from_id(id).map_err(|error| {
        ToolError::new(crate::error::KERNEL_ERROR, error.to_string())
            .with_details(serde_json::json!({ "field": field, "blend_id": id }))
    })
}

/// Canonical kebab-case name for a kernel mode, for round-tripping results.
pub fn name_of(mode: BlendMode) -> &'static str {
    LAYER_MODES
        .iter()
        .find(|(_, _, canonical)| canonical == &format!("{mode:?}"))
        .map(|(_, kebab, _)| *kebab)
        .unwrap_or("pass-through")
}

pub fn id_of(mode: BlendMode) -> u32 {
    LAYER_MODES
        .iter()
        .find(|(_, _, canonical)| canonical == &format!("{mode:?}"))
        .map(|(id, _, _)| *id)
        .unwrap_or(PASS_THROUGH_ID)
}

fn normalize(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn unknown_mode(field: &str) -> ToolError {
    let names: Vec<&str> = LAYER_MODES.iter().map(|(_, name, _)| *name).collect();
    ToolError::invalid(field, "unknown blend mode").with_details(serde_json::json!({
        "accepted_ids": "0..=26",
        "accepted_names": names,
    }))
}
