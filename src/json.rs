//! Strict argument reading.
//!
//! Every accessor validates type and range and reports the offending field, so
//! a client sees `{"code":"INVALID_ARGUMENT","field":"height"}` instead of a
//! panic or a silent default.

use crate::error::{ToolError, ToolResult};
use serde_json::{Map, Value};

pub struct Args {
    map: Map<String, Value>,
    prefix: String,
}

impl Args {
    /// `arguments` may be omitted entirely by some clients; treat it as `{}`.
    pub fn new(value: Option<&Value>) -> ToolResult<Self> {
        match value {
            None | Some(Value::Null) => Ok(Self {
                map: Map::new(),
                prefix: String::new(),
            }),
            Some(Value::Object(map)) => Ok(Self {
                map: map.clone(),
                prefix: String::new(),
            }),
            Some(_) => Err(ToolError::invalid("arguments", "must be a JSON object")),
        }
    }

    fn at(&self, key: &str) -> String {
        if self.prefix.is_empty() {
            key.to_owned()
        } else {
            format!("{}.{}", self.prefix, key)
        }
    }

    pub fn has(&self, key: &str) -> bool {
        self.map.get(key).is_some_and(|v| !v.is_null())
    }

    /// Reject typos instead of silently ignoring a misspelled option.
    pub fn deny_unknown(&self, allowed: &[&str]) -> ToolResult<()> {
        for key in self.map.keys() {
            if !allowed.contains(&key.as_str()) {
                return Err(ToolError::invalid(
                    self.at(key),
                    format!("unknown field; accepted fields are: {}", allowed.join(", ")),
                ));
            }
        }
        Ok(())
    }

    pub fn raw(&self, key: &str) -> Option<&Value> {
        self.map.get(key).filter(|v| !v.is_null())
    }

    pub fn require(&self, key: &str) -> ToolResult<&Value> {
        self.raw(key)
            .ok_or_else(|| ToolError::invalid(self.at(key), "missing required field"))
    }

    pub fn str(&self, key: &str) -> ToolResult<&str> {
        let value = self.require(key)?;
        value
            .as_str()
            .ok_or_else(|| ToolError::invalid(self.at(key), "must be a string"))
    }

    pub fn opt_str(&self, key: &str) -> ToolResult<Option<&str>> {
        match self.raw(key) {
            None => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.as_str())),
            Some(_) => Err(ToolError::invalid(self.at(key), "must be a string")),
        }
    }

    pub fn bool(&self, key: &str) -> ToolResult<bool> {
        let value = self.require(key)?;
        value
            .as_bool()
            .ok_or_else(|| ToolError::invalid(self.at(key), "must be a boolean"))
    }

    pub fn opt_bool(&self, key: &str, default: bool) -> ToolResult<bool> {
        match self.raw(key) {
            None => Ok(default),
            Some(Value::Bool(value)) => Ok(*value),
            Some(_) => Err(ToolError::invalid(self.at(key), "must be a boolean")),
        }
    }

    pub fn u32(&self, key: &str, min: u32, max: u32) -> ToolResult<u32> {
        let value = self.require(key)?;
        let number = value
            .as_u64()
            .ok_or_else(|| ToolError::invalid(self.at(key), "must be a non-negative integer"))?;
        if number > u64::from(u32::MAX) || (number as u32) < min || (number as u32) > max {
            return Err(ToolError::invalid(
                self.at(key),
                format!("must be an integer in {min}..={max}"),
            ));
        }
        Ok(number as u32)
    }

    pub fn opt_u32(&self, key: &str, min: u32, max: u32, default: u32) -> ToolResult<u32> {
        if self.has(key) {
            self.u32(key, min, max)
        } else {
            Ok(default)
        }
    }

    pub fn u64(&self, key: &str) -> ToolResult<u64> {
        let value = self.require(key)?;
        value
            .as_u64()
            .ok_or_else(|| ToolError::invalid(self.at(key), "must be a non-negative integer"))
    }

    pub fn f64(&self, key: &str, min: f64, max: f64) -> ToolResult<f64> {
        self.opt_f64(key, min, max)?
            .ok_or_else(|| ToolError::invalid(self.at(key), "missing required field"))
    }

    pub fn opt_f64(&self, key: &str, min: f64, max: f64) -> ToolResult<Option<f64>> {
        let Some(value) = self.raw(key) else {
            return Ok(None);
        };
        let number = value
            .as_f64()
            .ok_or_else(|| ToolError::invalid(self.at(key), "must be a number"))?;
        if !number.is_finite() || number < min || number > max {
            return Err(ToolError::invalid(
                self.at(key),
                format!("must be a finite number in {min}..={max}"),
            ));
        }
        Ok(Some(number))
    }

    pub fn array(&self, key: &str) -> ToolResult<&Vec<Value>> {
        let value = self.require(key)?;
        value
            .as_array()
            .ok_or_else(|| ToolError::invalid(self.at(key), "must be an array"))
    }

    pub fn object(&self, key: &str) -> ToolResult<Args> {
        let value = self.require(key)?;
        let map = value
            .as_object()
            .ok_or_else(|| ToolError::invalid(self.at(key), "must be an object"))?;
        Ok(Self {
            map: map.clone(),
            prefix: self.at(key),
        })
    }

    pub fn opt_object(&self, key: &str) -> ToolResult<Option<Args>> {
        match self.raw(key) {
            None => Ok(None),
            Some(_) => self.object(key).map(Some),
        }
    }
}

/// `{"x":..,"y":..}` or `[x,y]`.
pub fn point(value: &Value, field: &str) -> ToolResult<(f64, f64)> {
    if let Value::Array(items) = value {
        if items.len() != 2 {
            return Err(ToolError::invalid(field, "must be [x, y]"));
        }
        let x = items[0]
            .as_f64()
            .ok_or_else(|| ToolError::invalid(field, "x must be a number"))?;
        let y = items[1]
            .as_f64()
            .ok_or_else(|| ToolError::invalid(field, "y must be a number"))?;
        return Ok((x, y));
    }
    let args = Args::new(Some(value))?;
    args.deny_unknown(&["x", "y"])?;
    Ok((
        args.f64("x", -2_000_000.0, 2_000_000.0)?,
        args.f64("y", -2_000_000.0, 2_000_000.0)?,
    ))
}
