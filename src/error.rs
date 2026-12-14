//! Tool-level error type.
//!
//! Every tool failure carries a stable machine code, the offending field when
//! one is known, and whether the client may safely retry. Tool failures are
//! reported as MCP `tools/call` results with `isError: true` (not as JSON-RPC
//! protocol errors), so an agent can read the code and correct its arguments.

use std::fmt;

pub const INVALID_ARGUMENT: &str = "INVALID_ARGUMENT";
pub const NOT_FOUND: &str = "NOT_FOUND";
pub const INVALID_STATE: &str = "INVALID_STATE";
pub const LAYER_LOCKED: &str = "LAYER_LOCKED";
pub const RESOURCE_LIMIT: &str = "RESOURCE_LIMIT";
pub const UNSUPPORTED: &str = "UNSUPPORTED";
pub const BUSY: &str = "BUSY";
pub const KERNEL_ERROR: &str = "KERNEL_ERROR";
pub const IO_ERROR: &str = "IO_ERROR";
pub const CANCELLED: &str = "CANCELLED";
pub const INTERNAL: &str = "INTERNAL";

#[derive(Clone, Debug)]
pub struct ToolError {
    pub code: &'static str,
    pub message: String,
    pub field: Option<String>,
    pub retryable: bool,
    pub hint: Option<Box<str>>,
    /// Extra structured detail (attempt counts, paths, kernel status...).
    pub details: Option<Box<serde_json::Value>>,
}

impl ToolError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            field: None,
            retryable: false,
            hint: None,
            details: None,
        }
    }

    pub fn invalid(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            field: Some(field.into()),
            ..Self::new(INVALID_ARGUMENT, message)
        }
    }

    pub fn not_found(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            field: Some(field.into()),
            ..Self::new(NOT_FOUND, message)
        }
    }

    /// The client sent `notifications/cancelled` and the tool stopped at a safe
    /// point. Not retryable as-is: the caller decides whether to resume.
    pub fn cancelled(message: impl Into<String>) -> Self {
        Self::new(CANCELLED, message)
            .with_hint("the request was cancelled; uncommitted kernel work was rolled back")
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(INTERNAL, message)
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into().into_boxed_str());
        self
    }

    pub fn with_details(mut self, details: serde_json::Value) -> Self {
        self.details = Some(Box::new(details));
        self
    }

    pub fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }

    /// Stable JSON shape returned inside the MCP text content.
    pub fn to_json(&self) -> serde_json::Value {
        let mut value = serde_json::json!({
            "ok": false,
            "code": self.code,
            "message": self.message,
            "retryable": self.retryable,
        });
        if let Some(field) = &self.field {
            value["field"] = serde_json::Value::String(field.clone());
        }
        if let Some(hint) = &self.hint {
            value["hint"] = serde_json::Value::String(hint.to_string());
        }
        if let Some(details) = &self.details {
            value["details"] = (**details).clone();
        }
        value
    }
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.field {
            Some(field) => write!(f, "{} ({}): {}", self.code, field, self.message),
            None => write!(f, "{}: {}", self.code, self.message),
        }
    }
}

impl std::error::Error for ToolError {}

pub type ToolResult<T> = std::result::Result<T, ToolError>;

impl From<paint_core::Error> for ToolError {
    fn from(error: paint_core::Error) -> Self {
        use paint_core::Error as E;
        let code = match error {
            E::InvalidArgument(_) => INVALID_ARGUMENT,
            E::Busy => BUSY,
            E::LayerLocked => LAYER_LOCKED,
            E::NoStroke => INVALID_STATE,
            E::LayerNotFound(_) => NOT_FOUND,
            E::LastLayer => INVALID_STATE,
            E::ResourceLimit(_) => RESOURCE_LIMIT,
            E::HistoryStorage(_) | E::Storage(_) => KERNEL_ERROR,
        };
        let retryable = matches!(error, E::Busy);
        Self {
            retryable,
            ..Self::new(code, error.to_string())
        }
    }
}

impl From<paint_io::Error> for ToolError {
    fn from(error: paint_io::Error) -> Self {
        use paint_io::Error as E;
        match error {
            E::Io(io) => io.into(),
            E::Core(core) => core.into(),
            E::Cancelled => Self::new(CANCELLED, "file operation cancelled"),
            E::Codec(message) => Self::new(UNSUPPORTED, format!("codec: {message}")),
            E::Invalid(message) => Self::new(INVALID_ARGUMENT, message),
            E::Unsupported(message) => Self::new(UNSUPPORTED, message),
            E::Limit(message) => Self::new(RESOURCE_LIMIT, format!("limit: {message}")),
        }
    }
}

impl From<std::io::Error> for ToolError {
    fn from(error: std::io::Error) -> Self {
        let retryable = is_transient(&error);
        Self {
            retryable,
            ..Self::new(IO_ERROR, error.to_string())
        }
    }
}

impl From<serde_json::Error> for ToolError {
    fn from(error: serde_json::Error) -> Self {
        Self::new(INVALID_ARGUMENT, format!("json: {error}"))
    }
}

/// Windows sharing violations, transient locks and interrupted syscalls can be
/// retried; hard failures (no such directory, disk full) cannot.
pub fn is_transient(error: &std::io::Error) -> bool {
    use std::io::ErrorKind;
    if matches!(
        error.kind(),
        ErrorKind::Interrupted
            | ErrorKind::WouldBlock
            | ErrorKind::TimedOut
            | ErrorKind::PermissionDenied
            | ErrorKind::AlreadyExists
    ) {
        return true;
    }
    // 5 = access denied, 32 = sharing violation, 33 = lock violation.
    matches!(error.raw_os_error(), Some(5) | Some(32) | Some(33))
}
