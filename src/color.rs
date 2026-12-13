//! Colour input decoding.
//!
//! The kernel stores linear premultiplied RGBA32F (`Pixel::from_straight`
//! premultiplies for us). Humans and agents speak sRGB, so every colour that
//! enters this bridge is declared sRGB and converted here exactly once.
//!
//! Accepted forms:
//! * `"#RRGGBB"` / `"#RRGGBBAA"` (gamma-encoded sRGB hex)
//! * `[r, g, b]` / `[r, g, b, a]` floats in `0..=1`, also sRGB-encoded

use crate::error::{ToolError, ToolResult};
use paint_core::Pixel;
use serde_json::Value;

#[derive(Clone, Copy, Debug)]
pub struct Color {
    /// Gamma-encoded sRGB components, alpha in `0..=1`.
    pub srgb: [f64; 4],
}

impl Color {
    pub fn white() -> Self {
        Self {
            srgb: [1.0, 1.0, 1.0, 1.0],
        }
    }

    pub fn parse(value: &Value, field: &str) -> ToolResult<Self> {
        match value {
            Value::String(text) => Self::parse_hex(text, field),
            Value::Array(items) => {
                if items.len() != 3 && items.len() != 4 {
                    return Err(ToolError::invalid(
                        field,
                        "must be [r, g, b] or [r, g, b, a] with components in 0..=1",
                    ));
                }
                let mut srgb = [0.0, 0.0, 0.0, 1.0];
                for (index, item) in items.iter().enumerate() {
                    let component = item.as_f64().ok_or_else(|| {
                        ToolError::invalid(format!("{field}[{index}]"), "must be a number")
                    })?;
                    if !component.is_finite() || !(0.0..=1.0).contains(&component) {
                        return Err(ToolError::invalid(
                            format!("{field}[{index}]"),
                            "must be a finite number in 0..=1",
                        ));
                    }
                    srgb[index] = component;
                }
                Ok(Self { srgb })
            }
            _ => Err(ToolError::invalid(
                field,
                "must be a \"#RRGGBB\"/\"#RRGGBBAA\" string or an [r,g,b(,a)] array",
            )),
        }
    }

    pub fn parse_hex(text: &str, field: &str) -> ToolResult<Self> {
        let digits = text.strip_prefix('#').unwrap_or(text);
        let bytes = match digits.len() {
            6 | 8 => digits,
            _ => {
                return Err(ToolError::invalid(
                    field,
                    "hex colour must be 6 or 8 digits (#RRGGBB or #RRGGBBAA)",
                ))
            }
        };
        if !bytes.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ToolError::invalid(
                field,
                "hex colour contains non-hex digits",
            ));
        }
        let channel = |index: usize| -> f64 {
            u8::from_str_radix(&bytes[index * 2..index * 2 + 2], 16).unwrap_or(0) as f64 / 255.0
        };
        let alpha = if bytes.len() == 8 { channel(3) } else { 1.0 };
        Ok(Self {
            srgb: [channel(0), channel(1), channel(2), alpha],
        })
    }

    /// Straight linear RGB in `0..=1`, as expected by `ExportOptions::background`.
    pub fn linear_rgb(&self) -> [f32; 3] {
        [
            srgb_to_linear(self.srgb[0]) as f32,
            srgb_to_linear(self.srgb[1]) as f32,
            srgb_to_linear(self.srgb[2]) as f32,
        ]
    }

    pub fn pixel(&self) -> ToolResult<Pixel> {
        Pixel::from_straight([
            srgb_to_linear(self.srgb[0]) as f32,
            srgb_to_linear(self.srgb[1]) as f32,
            srgb_to_linear(self.srgb[2]) as f32,
            self.srgb[3] as f32,
        ])
        .map_err(Into::into)
    }
}

/// IEC 61966-2-1 sRGB transfer function.
fn srgb_to_linear(component: f64) -> f64 {
    if component <= 0.040_45 {
        component / 12.92
    } else {
        ((component + 0.055) / 1.055).powf(2.4)
    }
}
