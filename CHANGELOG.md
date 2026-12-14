# Changelog

All notable changes to this project are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and
this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `open_document` — import an existing png/jpeg/webp/ora file as a live document
  (ORA keeps its layer stack) so further strokes and exports can build on it.
- `close_document` — release a document and everything it holds (tiles, undo
  history, scratch space), reporting the freed footprint.
- `--max-documents` (default 8) and a hard registry cap: `create_document` /
  `open_document` now fail with `RESOURCE_LIMIT` + a `close_document` hint instead
  of growing until the process dies.
- `undo` / `redo` — move through committed history (`steps` 1..=1000), newest
  first and back. Each call returns the applied count, `exhausted`, `can_undo` /
  `can_redo`, remaining depth, and the touched actions as
  `{kind, action}` where `kind` is the `PAINT_HISTORY_*` id from the generated
  header `ui/include/paint_api.h`. Running out of history reports `applied: 0`
  instead of failing.
- `document_info` reports the document count against the cap.
- GitHub repository hygiene: `LICENSE` (CC BY-NC-SA 4.0), `NOTICE`, `SECURITY.md`,
  `CONTRIBUTING.md`, issue/PR templates, `.gitattributes`, `.editorconfig`,
  `rustfmt.toml`, and a CI workflow (build + test + demo on Windows/Linux/macOS,
  fmt + clippy, MSRV 1.85).

### Changed

- `Cargo.toml` now points its kernel path dependencies at the sibling
  `../DrawVerse/core/crates/*` layout.
- Build and runtime output moved out of the crate: `.cargo/config.toml` redirects
  `target-dir` to `../.cache/mcp-server-for-drawverse-target`, while `examples/pipeline.rs`
  and `--self-check` write to `../out/`. The crate directory now contains source
  only.
- `initialize` no longer advertises a capability it does not implement:
  `logging/setLevel` is now handled (invalid levels return `-32602`), and `debug`
  enables stderr diagnostics.

### Documented

- `docs/feasibility.md` records the pre-implementation probe: the headless,
  Qt-free `create → stroke → export` path and the programmatic pressure-point
  stroke both hold, with file/line evidence.

## [0.1.0] - 2026-12-13

Initial experimental release.

### Added

- stdio MCP server (newline-delimited JSON-RPC 2.0) over the DrawVerse kernel:
  `initialize`, `ping`, `tools/list`, `tools/call`, `logging/setLevel`, `exit`.
- Tools: `create_document`, `add_layer`, `set_blend`, `load_brush`, `stroke`,
  `fill`, `selection_rectangle`, `selection_ellipse`, `selection_lasso`,
  `selection_wand`, `selection_clear`, `transform`, `liquify`, `export`,
  `document_info`.
- Brush loading from `.vbr` packages, `.abr` sets (first preset) and the kernel's
  built-in presets.
- Atomic export to png/jpeg/webp/ora with bounded retry on transient file locks
  and post-write container-signature verification.
- `--export-root` write sandbox, `--max-points` stroke guard, `--self-check`
  smoke run, `examples/pipeline.rs` end-to-end demo.
