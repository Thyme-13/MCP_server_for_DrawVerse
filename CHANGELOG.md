# Changelog

All notable changes to this project are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and
this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `analyze_reference` — decode a local image (png/jpeg/webp/ora), sample it on
  a bounded raster (`resolution` 32..=1024, default 256) and return a median-cut
  palette (hex, rgb, share), the original and sampled dimensions, and a coarse
  grid of palette indices (longer side 16 cells, top-left origin). Read-only.
- `trace_reference` — paint a raster layer of a document from a reference
  image. `style: "flat"` posterises to `colors` (2..=32), traces each
  connected region's outer contour and fills it with polygon-selection bucket
  fills, outer regions first so holes come back on top; `min_area`, `simplify`
  (Douglas-Peucker tolerance) and `max_regions` bound the work. `style:
  "strokes"` lays down layered painterly strokes along the local edge
  direction, large to small, split 20% / 30% / 50% across three passes;
  `stroke_count` (3..=3000, default 800), `brush` preset and `max_size` control
  them. The reference is stretched to the document aspect ratio, flattened
  over white and sampled at `resolution` (32..=1024, default 512);
  the document selection is restored afterwards.
- `preview` and `layer_preview` accept `crop` (`x`, `y`, `width`, `height` in
  document pixels) to render a sub-rectangle at native resolution and `grid`
  (step in document pixels) to overlay magenta coordinate lines and list them
  in the reply's `grid` field. Neither the document nor
  `non_transparent_pixels` includes the overlay.
- `stroke` accepts per-call `size` (tip diameter in pixels, 1..=2000) and
  `spacing` (fraction of the diameter, 0.01..=0.5) overrides. The bridge maps
  them to the kernel's `Brush.radius` (`size / 2`, clamped to 0.5..=1000) and
  `Brush.spacing` (`spacing * 2`, clamped to 0.02..=1.0), so one stroke can be
  thicker, thinner or denser without touching the loaded brush; the result
  echoes the effective `diameter_px` and `spacing`.
- Configurable history ceiling: `--max-history-commands <N>` sets the
  server-wide default for new documents and
  `create_document.max_history_commands` overrides it per document (both
  1..=1_000_000; kernel default 100 commands; the 64 MiB byte budget is
  unchanged). `document_info` reports `history.max_commands`, `max_bytes` and
  `disk_bytes`.
- Layer editing tools, each one undoable kernel command: `remove_layer`
  (optional `keep_group_children` for groups; a layer's mask goes with it),
  `duplicate_layer`, `reorder_layer` (`above` / `below` / `into` a group /
  `top`, mapped to `drop_layers`), `set_layer` (rename, visibility, opacity)
  and `merge_down` (raster into its lower sibling, or flatten a group).
- Mask editing: `add_mask` creates an empty mask on a layer (kernel `add_mask`),
  makes it the active layer and returns `mask_layer_id`; `stroke` with that
  `layer_id` (or with the mask active) paints the mask, where dark ink hides and
  white / unpainted pixels reveal. `set_mask_linked` toggles the mask link flag
  on the mask layer id. One mask per layer, masks cannot own masks, and both
  checks carry the existing mask id in `details`.
- `select_history` jumps to any retained history position in one call (kernel
  `select_history`): `depth` counts from the oldest retained state, current
  depth is `history.undo`, and values above it replay redo. The reply reports
  `changed`, `previous_depth`, `moved` and the traversed `actions` in the same
  order as stepping undo/redo; out-of-range depth returns `INVALID_ARGUMENT`
  with the reachable range.
- `layer_preview` renders one layer on its own through `Document::layer_preview`:
  raw content at normal blend, full fill and no clipping; masks turn into an
  opaque greyscale thumbnail and groups compose their descendants. It reports
  `layer_kind` (`raster` / `mask` / `group` / `image`) with the same proxy
  fields and `image` block as `preview`.
- `--max-frame-bytes <N>` (default 64 MiB, minimum 256): the stdin reader reads
  frames through a bounded buffer, drains an oversized line without holding it
  and answers `-32600`; a non-UTF-8 frame answers `-32700`. Neither closes the
  transport, so the next frame is served normally.
- `tests/protocol.rs` drives the compiled binary over stdio: version
  negotiation and fallback, notification silence, malformed / batch /
  missing-method / unknown-method error codes, oversized and non-UTF-8 frames,
  `isError` tool failures and `notifications/progress` with a progress token.
  `mcp.rs` gained unit tests for the bounded frame reader.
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
- `preview` — render a scaled-down PNG of the whole document through
  `paint_render::render_sampled_preview` and return it as an MCP `image` content
  block, so a client can look at the canvas without exporting. Reads a
  `DocumentSnapshot`; never mutates the document and never upscales.
- Long tools honour `notifications/cancelled` and emit
  `notifications/progress` when the request carries `_meta.progressToken`:
  `stroke` reports every 64 samples and rolls back a cancelled stroke,
  `undo`/`redo` report per step, `export` reports its three phases and stops
  before the commit point, `preview` reports start and completion.
- `paint-storage` is wired in: one budgeted `ScratchSpace` per process
  (`--scratch-dir`, `--scratch-min-free-mb`, default system temp / 512 MiB) backs
  every document, and `document_info` reports its directory and free space.
- GitHub repository hygiene: `LICENSE` (CC BY-NC-SA 4.0), `NOTICE`, `SECURITY.md`,
  `CONTRIBUTING.md`, issue/PR templates, `.gitattributes`, `.editorconfig`,
  `rustfmt.toml`, and a CI workflow (build + test + demo on Windows/Linux/macOS,
  fmt + clippy, MSRV 1.88).

- `install.py` — a standard-library installer that checks the cargo version
  (rejects anything below 1.88), clones the kernel into the sibling directory
  when `../DrawVerse` is missing, builds with `--locked`, runs the produced
  binary with `--version` as a smoke test, then prints the client configuration.
  `--write-config [PATH]` merges `mcpServers.drawverse` into an existing client
  config (other keys kept, timestamped `.bak` written first, invalid JSON left
  untouched), `--debug` / `--no-build` / `--no-clone` / `--kernel-repo` cover the
  remaining cases. It writes nothing inside the crate.

### Changed

- `preview` and `layer_preview` share one render path (proxy sizing, point
  sampling, premultiplied-alpha straightening, PNG encoding); `preview` output
  is unchanged.
- `stroke`'s `layer_id` accepts a mask layer id and its description documents
  mask painting; the tool count is 29.
- `install.py` locates the binary through one helper that honours
  `CARGO_TARGET_DIR` (a relative value resolves against the crate root), so
  `--no-build` works in CI layouts as well as with the default `.cache` target.
- CI runs `python3 -m py_compile install.py` and `install.py --help`, and on
  Linux verifies that `install.py --no-build` resolves the binary produced by
  the build step.
- `document_info` layer entries are produced by the same `layer_summary`
  helper as the layer tools and now include `parent_layer_id`, `visible` and
  `opacity`; floats echoed to clients are rounded to four decimals.
- `create_document` echoes the effective `max_history_commands`; layer edit
  replies include `parent_layer_id` and the updated layer summary.

- Declared MSRV is 1.88, not 1.85. The kernel pins `zip = "=9.0.5"` for ORA
  export and that crate requires Rust 1.88, so 1.85 can never build the
  dependency graph even though the kernel itself declares 1.85. The MSRV job now
  uses 1.88.0.

- CI runs from a sibling layout that matches the crate's path dependencies:
  this repository is checked out into `app/` and the kernel into `DrawVerse/`,
  so `../DrawVerse/core/crates/*` resolves. Previously the kernel landed beside
  the workspace root while cargo looked one level above it, and every build,
  test and clippy step failed with "no matching package named `paint-core`
  found". The kernel checkout also defaults to `MoHanFox/DrawVerse`, with
  `DRAWVERSE_REPOSITORY` as an override, instead of requiring the variable.

- **Tools now run on a worker thread.** A reader thread parses stdin, the worker
  owns the bridge and executes one tool at a time, and the main thread
  multiplexes both, so `ping`, `tools/list` and `notifications/cancelled` keep
  working while a long tool runs. Previously an in-flight export or a 100k-point
  stroke blocked the entire protocol loop.
- `Bridge` gained `call_tool_with(name, arguments, cancel, progress)`;
  `call_tool` keeps its old signature for tests and the example.
- `image` moved from a dev-dependency to a dependency (PNG encoding for preview).
- `Cargo.toml` now points its kernel path dependencies at the sibling
  `../DrawVerse/core/crates/*` layout.
- Build and runtime output moved out of the crate: `.cargo/config.toml` redirects
  `target-dir` to `../.cache/mcp-server-for-drawverse-target`, while `examples/pipeline.rs`
  and `--self-check` write to `../out/`. The crate directory now contains source
  only.
- `initialize` no longer advertises a capability it does not implement:
  `logging/setLevel` is now handled (invalid levels return `-32602`), and `debug`
  enables stderr diagnostics.

### Fixed

- The `exit` notification now terminates the process on its own. The receive
  loop used to keep waiting for stdin EOF after `exit`, so a client that left
  the pipe open kept the server process alive until it was killed; dispatching
  `exit` now returns from the loop immediately (detached reader/worker threads
  end with the process) and the process exits with status 0. Covered by
  `exit_notification_ends_the_process_without_closing_stdin` in
  `tests/protocol.rs`.

### Documented

- README spells out where the optional `DRAWVERSE_REPOSITORY` repository
  variable lives (Settings → Secrets and variables → Actions → Variables) and
  what to put in it, instead of only naming the variable.
- README's verification record shows the real `cargo test --locked` counts
  (currently 28 contract + 5 protocol + 7 unit) instead of the stale `10 passed`.
- README documents the reference-image workflow (`preview` with `crop` / `grid`,
  `analyze_reference`, `trace_reference` flat and strokes) and its limits.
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
