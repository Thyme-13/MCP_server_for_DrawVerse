# Security Policy

## Scope

`MCP_server_for_DrawVerse` is a **local, single-user, stdio** process. It has no network
listener, no authentication and no multi-tenant isolation: the security boundary
is "who can start this process". Anyone who can run it can already read and write
the same files.

## Relevant risks

| Risk | Current behaviour | Mitigation |
| --- | --- | --- |
| Arbitrary file write | `export` writes wherever the resolved path points | Use `--export-root <DIR>`; escapes via `..` are rejected |
| Arbitrary file read | `open_document` / `load_brush` read any readable path | Run under an OS account with the least necessary access |
| Resource exhaustion | Each open document holds tiles, history and scratch space | `--max-documents` (default 8) and `--max-points` (default 100000) cap the obvious vectors |
| Huge single frame | stdin is read line by line with no size cap | Keep clients trusted; a size guard is on the roadmap |
| Data loss | Documents are memory-only; `close_document` and crashes discard them | `export` is the only durable write; export early and often |

`--export-root` performs a canonicalised prefix check on the deepest existing
ancestor, so `..` traversal and symlink-free prefixes are handled. It is a
guard-rail against a confused agent, **not** a sandbox against a hostile one.

## Reporting

This is a non-commercial, study-oriented project. Please open a private security
advisory on the GitHub repository (Security → Report a vulnerability) rather than
a public issue. Include:

- the tool call or file that triggers the problem,
- whether `--export-root` was set,
- the platform and `mcp-server-for-drawverse --version`.

There is no bounty and no guaranteed response time. Kernel-level issues
(painting correctness, crashes inside `paint-core`) belong to the upstream
DrawVerse project (<https://github.com/MoHanFox/DrawVerse>), not here.
