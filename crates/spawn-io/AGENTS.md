# spawn-io

Local rules for `spawn-io` (crate). Global rules: [root AGENTS.md](../../AGENTS.md).

## Purpose

Low-level data input/output: filesystem operations, byte streams, virtual paths/mounts, and resource access primitives that other crates build on. Not about user input devices.

## Responsibilities

- Filesystem access and path handling (`EXISTS`: `VirtualPath`, `ByteSource`, `DirectorySource`, `MemorySource`); stream/reader/writer abstractions (`PLANNED`).
- Virtual file systems/mounts (e.g. packaged archives vs. loose files) if a feature requires them.
- Sync and async read primitives with explicit error types.
- File watching primitives for hot reload, if needed.

## Non-Responsibilities

- Keyboard/mouse/gamepad input (`spawn-input`) and windowing/OS events (`spawn-platform`).
- Asset identity, parsing, caching (`spawn-assets`); scene/data formats (`spawn-scene`); network sockets (`spawn-network`).
- Exposing any I/O to Luau: scripts get no filesystem access ([root: Data-Driven Design and Scripting Security](../../AGENTS.md#data-driven-design-and-scripting-security)).

## Architectural Boundaries

- Foundation-level: depends on no higher `spawn-*` crate. Consumers: `spawn-assets`, `spawn-scene`, tools.
- Platform-specific behavior stays behind this crate's API; coordinate with `spawn-platform` only where OS integration is unavoidable, without duplicating it.

## Public API Guidelines

- Typed errors (path, operation, cause); no panics on I/O failure.
- Paths are validated; traversal outside permitted roots is rejected where sandboxing applies.

## Internal Design Principles

- Backends are swappable behind a narrow interface to allow in-memory test sources.
- No global working-directory assumptions.

## Performance and Safety

- Bounded reads for untrusted sizes; avoid copying large buffers; async paths must not block the simulation tick.

## Testing Requirements

- Tests against temp directories and in-memory backends; path-traversal and error-path tests.

## Governing Decisions

- **Accepted (binding):** [ADR-0015](../../docs/adr/0015-asset-pipeline.md) (asset pipeline). Global rules: [INVARIANTS](../../docs/architecture/INVARIANTS.md), [GATES](../../docs/architecture/GATES.md).
- **Proposed (not binding yet; do not implement contrary designs):** [ADR-0024](../../docs/adr/0024-packages-and-game-extensions.md) (packages and extensions).
- **Approved third-party crates** ([DEPENDENCIES](../../docs/DEPENDENCIES.md)): `rustix`. Any other crate needs owner approval first.

## Current Implementation Status

`EXISTS` (ADR-0015 first version): `#![forbid(unsafe_code)]`, no dependencies.

| Item | Module | Notes |
| --- | --- | --- |
| `VirtualPath`, `MAX_VIRTUAL_PATH_BYTES` | `path` | Normalized relative `/`-separated UTF-8 path: rejects empty, absolute, `.`/`..`/empty segments, `\\`, `:` and control characters; `resolve` applies a glTF-style relative reference lexically and errors when it leaves the root |
| `ByteSource` | `source` | `Send + Sync` read-only trait: `label`, `read(path, max_bytes)` (bounded before allocating), `exists`, `list` (sorted) |
| `DirectorySource` | `source` | Files under a canonicalized directory; symlinks that resolve outside the root return `IO-0005`; `list` does not follow symlinks (`MAX_LIST_DEPTH` 32, `MAX_LISTED_FILES` 100 000); `disk_path` for tools that write next to sources |
| `MemorySource` | `source` | In-memory backend for tests |
| `IoError`, `IoErrorKind` | `error` | Boxed, located, coded, with path, detail and flattened cause (ADR-0009) |

**Error codes:**

| Code | Kind | Meaning |
| --- | --- | --- |
| `IO-0001` | `InvalidPath` | Not a valid virtual path, or a relative reference leaves the root |
| `IO-0002` | `NotFound` | No file at the path |
| `IO-0003` | `TooLarge` | File larger than the caller's byte limit |
| `IO-0004` | `ReadFailed` | Operating-system read, stat or listing failure |
| `IO-0005` | `OutsideRoot` | The path resolves (through a symlink) outside the source root |

Not implemented: streams, async reads, archives/mounts, file watching, writes.

## Agent Instructions

- Do not add input-device or windowing code.
- Do not add asset parsing; stop at bytes and streams.
