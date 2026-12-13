# Contributing

Thanks for considering a change. This is a small, deliberately conservative
project: it wraps someone else's painting kernel without touching it, so the
rules are about **not breaking that boundary**.

## Ground rules

1. **Never modify `DrawVerse/`.** The kernel and the Qt/QML UI are upstream:
   <https://github.com/MoHanFox/DrawVerse>.
   The author of this bridge is not the author of the kernel, and the kernel is
   not maintained in step with this project. If a feature needs kernel work,
   open an issue describing the missing API instead of patching the kernel.
2. **No new runtime dependency without a reason.** `paint-ffi` is consumed with
   `default-features = false` on purpose (no `wgpu`, no graphics runtime). Qt must
   never enter the dependency graph.
3. **Vocabulary comes from the contract.** Blend-mode ids and export formats are
   taken from `DrawVerse/contracts/ffi/abi.md` and the kernel enums. Do not invent
   ids, names or formats.
4. **Every tool validates before it mutates.** A rejected call must leave the
   document byte-identical. Failures return a `ToolError` with a stable `code`,
   the offending `field` and a `retryable` flag — never a panic.
5. **Licence.** Contributions are accepted under CC BY-NC-SA 4.0. Non-commercial
   use only. By opening a pull request you agree to license your contribution
   under the same terms.

## Local setup

The kernel must exist as a sibling directory:

```
parent/
├── DrawVerse/            # upstream checkout: https://github.com/MoHanFox/DrawVerse
└── MCP_server_for_DrawVerse/     # this project
```

```bash
cargo build
cargo test
cargo run --example pipeline
```

Build artefacts land in `../.cache/mcp-server-for-drawverse-target` and demo output in `../out/`
(both outside the crate, configured by `.cargo/config.toml`). Do not commit or create
caches, logs or test output inside this directory.

> `Cargo.lock` is committed and must stay committed. The kernel pins
> `serde = "=1.0.229"`, a version that is now yanked on crates.io; only a
> lockfile can still resolve it. Deleting the lock breaks the build for everyone.

## Before opening a pull request

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo run --example pipeline        # must leave a non-empty ../out/pipeline.png
git status --porcelain DrawVerse    # must print nothing
```

## Where things live

| Area | File |
| --- | --- |
| MCP transport / JSON-RPC framing | `src/mcp.rs` |
| Tool registry and dispatch | `src/tools/mod.rs`, `src/bridge.rs` |
| One module per tool family | `src/tools/*.rs` |
| Argument validation | `src/json.rs` |
| Error taxonomy | `src/error.rs` |
| Kernel vocabulary mapping | `src/blend.rs`, `src/color.rs` |
| Document / brush registries | `src/documents.rs`, `src/brushes.rs` |
| Contract tests | `tests/tools.rs` |

New tool checklist: add `src/tools/<name>.rs` with a `tool()` returning
`Tool { name, description, input_schema, handler }`, register it in
`tools::tools()`, add a test, and update the README tool table.
