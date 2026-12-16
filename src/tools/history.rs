//! `undo` / `redo` — move through committed history.
//!
//! The kernel keeps history per document (`Document::undo` / `Document::redo`,
//! `core/crates/paint-core/src/document/mod.rs:3199/3212`); each successful step
//! swaps a whole committed command and returns `Ok(false)` — not an error —
//! when the stack is empty. Both directions restore pixels and selection only:
//! tool state (for example a wet brush reservoir) is not part of history.
//!
//! Action labels come from the `PAINT_HISTORY_*` constants in the generated
//! header `ui/include/paint_api.h`; the numeric `kind` is that constant's value
//! and is the field a client should switch on. Ids 36–38 have no
//! `PAINT_HISTORY_*` define in that header, so their labels are the kernel
//! variant names and are marked below.

use crate::error::{ToolError, ToolResult};
use crate::json::Args;
use crate::tools::{document_id_schema, Ctx, Tool};
use paint_core::HistoryAction;
use serde_json::{json, Value};

/// Upper bound for one call. Every step materializes one command's pixels, so
/// an unbounded count would block the stdio loop for an unbounded time.
pub const MAX_STEPS: u32 = 1000;

pub fn undo_tool() -> Tool {
    Tool {
        name: "undo",
        description: "Revert committed edits (strokes, fills, selections, layer changes) on a \
                      document, newest first. Stops early when history runs out instead of \
                      failing. Restores pixels and selection; tool state such as brush \
                      reservoir is not restored.",
        input_schema: schema,
        handler: undo,
    }
}

pub fn redo_tool() -> Tool {
    Tool {
        name: "redo",
        description: "Reapply edits previously reverted by undo, oldest first. Stops early when \
                      there is nothing to redo. Any new edit made after an undo discards the \
                      redo stack, as in the upstream editor.",
        input_schema: schema,
        handler: redo,
    }
}

pub fn select_tool() -> Tool {
    Tool {
        name: "select_history",
        description: "Jump straight to any retained history position in one command (kernel \
                      select_history), whether that means undoing or redoing. `depth` is counted \
                      from the oldest retained state: 0 is that state, the current undo count is \
                      the present, higher values replay redo. Intermediate states are not \
                      published; the result is identical to stepping with undo/redo.",
        input_schema: select_schema,
        handler: select_history,
    }
}

fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "steps": {
                "type": "integer",
                "minimum": 1,
                "maximum": MAX_STEPS,
                "default": 1,
                "description": "How many history entries to move through."
            }
        },
        "required": ["document_id"],
        "additionalProperties": false
    })
}

fn select_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "document_id": document_id_schema(),
            "depth": {
                "type": "integer",
                "minimum": 0,
                "description": "Target position from the oldest retained state: 0 = oldest state, \
                                document_info.history.undo = present, above that replays redo. Must \
                                not exceed undo + redo."
            }
        },
        "required": ["document_id", "depth"],
        "additionalProperties": false
    })
}

#[derive(Clone, Copy)]
enum Direction {
    Undo,
    Redo,
}

fn undo(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    run(ctx, args, Direction::Undo)
}

fn redo(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    run(ctx, args, Direction::Redo)
}

fn run(ctx: &mut Ctx<'_>, args: Args, direction: Direction) -> ToolResult<Value> {
    args.deny_unknown(&["document_id", "steps"])?;
    let document_id = args.str("document_id")?.to_owned();
    let steps = args.opt_u32("steps", 1, MAX_STEPS, 1)? as usize;
    let cancel = ctx.cancel;
    let progress = ctx.progress;
    let entry = ctx.doc_mut(&document_id)?;

    // Metadata only: `history_actions` never materializes pixel payloads.
    // Layout is [boundary, oldest..newest undo, top..bottom redo], so the entry
    // that the next call will move through sits at `undo_depth` for undo and at
    // `undo_depth + 1` for redo. Walking the snapshot keeps the labels aligned
    // even when a step fails half-way through.
    let actions = entry.doc.history_actions();
    let (undo_depth, _redo_depth) = entry.doc.history_depth();
    let (mut cursor, step): (isize, isize) = match direction {
        Direction::Undo => (undo_depth as isize, -1),
        Direction::Redo => (undo_depth as isize + 1, 1),
    };

    let mut moved: Vec<Value> = Vec::new();
    for _ in 0..steps {
        if cancel.is_cancelled() {
            // History steps are individual commits: the ones already applied
            // stay applied, the rest simply do not run.
            return Err(ToolError::cancelled(format!(
                "{} stopped after {} step(s); applied steps stay applied",
                match direction {
                    Direction::Undo => "undo",
                    Direction::Redo => "redo",
                },
                moved.len()
            )));
        }
        let changed = match direction {
            Direction::Undo => entry.doc.undo()?,
            Direction::Redo => entry.doc.redo()?,
        };
        if !changed {
            break;
        }
        if cursor >= 0 {
            if let Some(action) = actions.get(cursor as usize) {
                moved.push(json!({ "kind": *action as u32, "action": name_of(*action) }));
            }
        }
        cursor += step;
        progress.report(moved.len() as u64, Some(steps as u64), "history steps");
    }

    let (undo_depth, redo_depth) = entry.doc.history_depth();
    let applied = moved.len();
    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "direction": match direction { Direction::Undo => "undo", Direction::Redo => "redo" },
        "requested": steps,
        "applied": applied,
        "exhausted": applied < steps,
        "can_undo": undo_depth > 0,
        "can_redo": redo_depth > 0,
        "actions": moved,
        "history": {
            "undo": undo_depth,
            "redo": redo_depth,
            "bytes": entry.doc.history_bytes(),
        },
        "revision": entry.doc.revision(),
        "persisted": false,
    }))
}

fn select_history(ctx: &mut Ctx<'_>, args: Args) -> ToolResult<Value> {
    args.deny_unknown(&["document_id", "depth"])?;
    let document_id = args.str("document_id")?.to_owned();
    let depth = args.u64("depth")?;
    ctx.checkpoint("select_history was cancelled before moving")?;

    let entry = ctx.doc_mut(&document_id)?;
    let (undo, redo) = entry.doc.history_depth();
    let max = undo + redo;
    if depth > max as u64 {
        return Err(ToolError::invalid(
            "depth",
            format!(
                "depth {depth} is outside the reachable history 0..={max} (current depth {undo}, \
                 redo available {redo})"
            ),
        )
        .with_details(json!({ "current": undo, "max": max })));
    }
    let target = depth as usize;

    // Labels come from a metadata snapshot taken before the jump: the layout is
    // [boundary, oldest..newest undo, next-redo..oldest redo], so a backward
    // jump walks `target+1..=undo` downwards (newest first) and a forward jump
    // walks `undo+1..=target` upwards, exactly matching undo/redo step order.
    let actions = entry.doc.history_actions();
    let mut moved: Vec<Value> = Vec::new();
    if target < undo {
        for index in (target + 1..=undo).rev() {
            if let Some(action) = actions.get(index) {
                moved.push(json!({ "kind": *action as u32, "action": name_of(*action) }));
            }
        }
    } else if target > undo {
        for index in undo + 1..=target {
            if let Some(action) = actions.get(index) {
                moved.push(json!({ "kind": *action as u32, "action": name_of(*action) }));
            }
        }
    }

    let changed = entry.doc.select_history(target)?;
    let (undo_after, redo_after) = entry.doc.history_depth();
    Ok(json!({
        "ok": true,
        "document_id": document_id,
        "direction": if target <= undo { "undo" } else { "redo" },
        "previous_depth": undo,
        "depth": target,
        "changed": changed,
        "moved": moved.len(),
        "actions": moved,
        "can_undo": undo_after > 0,
        "can_redo": redo_after > 0,
        "history": {
            "undo": undo_after,
            "redo": redo_after,
            "bytes": entry.doc.history_bytes(),
        },
        "revision": entry.doc.revision(),
        "persisted": false,
    }))
}

/// Labels for `HistoryAction`. Values mirror the `PAINT_HISTORY_*` constants in
/// `ui/include/paint_api.h`; names use the same words in kebab case.
fn name_of(action: HistoryAction) -> &'static str {
    use HistoryAction as A;
    match action {
        A::Initial => "initial",
        A::Brush => "brush",
        A::Eraser => "eraser",
        A::SelectAll => "select-all",
        A::Selection => "selection",
        A::Deselect => "deselect",
        A::InvertSelection => "invert-selection",
        A::AddLayer => "add-layer",
        A::RemoveLayer => "remove-layer",
        A::LayerProperties => "layer-properties",
        A::LayerBlend => "layer-blend",
        A::LayerFill => "layer-fill",
        A::LayerLocks => "layer-locks",
        A::MoveLayer => "move-layer",
        A::Group => "group",
        A::Ungroup => "ungroup",
        A::Reparent => "reparent",
        A::Mask => "mask",
        A::Clipping => "clipping",
        A::ReleaseClipping => "release-clipping",
        A::Truncated => "truncated",
        A::EllipseSelection => "ellipse-selection",
        A::LassoSelection => "lasso-selection",
        A::MagicSelection => "magic-selection",
        A::PolygonSelection => "polygon-selection",
        A::Bucket => "bucket",
        A::Smudge => "smudge",
        A::DuplicateLayers => "duplicate-layers",
        A::PasteLayers => "paste-layers",
        A::MergeLayers => "merge-layers",
        A::Liquify => "liquify",
        A::LiquifyPush => "liquify-push",
        A::LiquifyBloat => "liquify-bloat",
        A::LiquifyTwirl => "liquify-twirl",
        A::LiquifyReconstruct => "liquify-reconstruct",
        A::LiquifyReset => "liquify-reset",
        A::FlipHorizontal => "flip-horizontal",
        A::FlipVertical => "flip-vertical",
        A::ClearSelectionPixels => "clear-selected-pixels",
        // 36–38: no PAINT_HISTORY_* define in the generated header.
        A::PlaceImage => "place-image",
        A::Transform => "transform",
        A::Rasterize => "rasterize",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Guards against a future kernel variant being silently mislabelled: every
    /// id here is copied from `ui/include/paint_api.h` (or noted as absent).
    #[test]
    fn action_ids_match_the_generated_header() {
        let known = [
            (HistoryAction::Initial, 0),
            (HistoryAction::Brush, 1),
            (HistoryAction::Eraser, 2),
            (HistoryAction::SelectAll, 3),
            (HistoryAction::Selection, 4),
            (HistoryAction::Deselect, 5),
            (HistoryAction::InvertSelection, 6),
            (HistoryAction::AddLayer, 7),
            (HistoryAction::RemoveLayer, 8),
            (HistoryAction::LayerProperties, 9),
            (HistoryAction::LayerBlend, 10),
            (HistoryAction::LayerFill, 11),
            (HistoryAction::LayerLocks, 12),
            (HistoryAction::MoveLayer, 13),
            (HistoryAction::Group, 14),
            (HistoryAction::Ungroup, 15),
            (HistoryAction::Reparent, 16),
            (HistoryAction::Mask, 17),
            (HistoryAction::Clipping, 18),
            (HistoryAction::Truncated, 19),
            (HistoryAction::EllipseSelection, 20),
            (HistoryAction::LassoSelection, 21),
            (HistoryAction::MagicSelection, 22),
            (HistoryAction::ReleaseClipping, 23),
            (HistoryAction::PolygonSelection, 24),
            (HistoryAction::Bucket, 25),
            (HistoryAction::Smudge, 26),
            (HistoryAction::DuplicateLayers, 27),
            (HistoryAction::PasteLayers, 28),
            (HistoryAction::MergeLayers, 29),
            (HistoryAction::Liquify, 30),
            (HistoryAction::LiquifyPush, 31),
            (HistoryAction::LiquifyBloat, 32),
            (HistoryAction::LiquifyTwirl, 33),
            (HistoryAction::LiquifyReconstruct, 34),
            (HistoryAction::LiquifyReset, 35),
            (HistoryAction::PlaceImage, 36),
            (HistoryAction::Transform, 37),
            (HistoryAction::Rasterize, 38),
            (HistoryAction::FlipHorizontal, 39),
            (HistoryAction::FlipVertical, 40),
            (HistoryAction::ClearSelectionPixels, 41),
        ];
        for (action, id) in known {
            assert_eq!(
                action as u32, id,
                "{action:?} id drifted from the generated header"
            );
        }
    }

    /// A label must exist for every action and never be empty.
    #[test]
    fn every_action_has_a_label() {
        assert_eq!(name_of(HistoryAction::Brush), "brush");
        assert_eq!(
            name_of(HistoryAction::ClearSelectionPixels),
            "clear-selected-pixels"
        );
        assert_eq!(name_of(HistoryAction::Transform), "transform");
    }
}
