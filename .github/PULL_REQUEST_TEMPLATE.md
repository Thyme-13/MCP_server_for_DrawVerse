## What changed

<!-- One paragraph. Link the issue if there is one. -->

## Why

## Checklist

- [ ] `cargo fmt --all -- --check` passes
- [ ] `cargo clippy --all-targets -- -D warnings` passes
- [ ] `cargo test` passes (new behaviour has a test in `tests/tools.rs`)
- [ ] `cargo run --example pipeline` still produces a non-empty `out/pipeline.png`
- [ ] No file under `DrawVerse/` was modified (kernel and UI stay untouched)
- [ ] Tool schemas stay within `contracts/` + generated-header vocabulary
- [ ] README / CHANGELOG updated when behaviour is user-visible

## Notes for reviewers
