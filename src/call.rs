//! Per-call cancellation and progress.
//!
//! Tools receive both through `Ctx`. Cancellation is cooperative: a long tool
//! checks the token at its own safe points (between stroke samples, between
//! history steps, before an export commit). The kernel does not accept a token
//! for single-shot commands such as `bucket_fill` or `begin_liquify`, so those
//! can only be cancelled before or after the call — documented per tool.

use paint_task::CancellationToken;

/// How far a long tool has got. `total` is `None` when the work is open ended.
///
/// Handlers may call this once per item; the transport decides how often an
/// update actually reaches the client, so this must stay cheap.
pub trait ProgressSink {
    fn report(&self, done: u64, total: Option<u64>, message: &str);
}

/// Sink for callers that do not want progress (tests, `--self-check`).
pub struct NoProgress;

impl ProgressSink for NoProgress {
    fn report(&self, _done: u64, _total: Option<u64>, _message: &str) {}
}

/// Cancellation token that can never be cancelled, for short-lived callers.
pub fn never_cancelled() -> CancellationToken {
    CancellationToken::default()
}
