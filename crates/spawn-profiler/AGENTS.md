# spawn-profiler

Local rules for `spawn-profiler` (crate). Global rules: [root AGENTS.md](../../AGENTS.md).

## Purpose

Observability infrastructure: frame and system timing, counters, structured spans/logging, and diagnostic output through an in-house logging/timing facade ([ADR-0009](../../docs/adr/0009-error-handling-and-diagnostics.md)), forwarding to Tracy in development builds; `tracing` is a design reference only.

## Responsibilities

- Logging facade: levels, targets, structured fields, sinks (EXISTS; file output and crash-report ring buffer PLANNED).
- Timing scopes and their per-thread statistics (EXISTS); counters (PLANNED).
- Export to developer tools: Tracy behind a feature, editor panels, trace files (PLANNED).
- Debug-overlay data sources (data only, PLANNED).

## Non-Responsibilities

- Rendering overlays (`spawn-render`/`spawn-ui`), editor UI (`spawn-editor`), gameplay metrics, error handling policy of other crates.

## Architectural Boundaries

- Foundation-level: depends on no higher `spawn-*` crate; any crate may use it. Must be removable/no-op in release configurations so subsystems are not forced to link heavy tooling.

## Public API Guidelines

- Minimal macros/functions; zero-cost when disabled; stable names for spans used by tools.

## Internal Design Principles

- Thread-local buffering; no global locks on the hot path.

## Performance and Safety

- Overhead per scope measured and documented; no allocation per sample in steady state; no sensitive data (paths, user info) in default output.

## Testing Requirements

- Tests for aggregation correctness and disabled-mode no-op behavior; overhead benchmarks.

## Governing Decisions

- **Accepted (binding):** [ADR-0009](../../docs/adr/0009-error-handling-and-diagnostics.md) (errors and diagnostics). Global rules: [INVARIANTS](../../docs/architecture/INVARIANTS.md), [GATES](../../docs/architecture/GATES.md).
- **Proposed (not binding yet; do not implement contrary designs):** [ADR-0020](../../docs/adr/0020-memory-strategy.md) (memory strategy).
- **Approved third-party crates** ([DEPENDENCIES](../../docs/DEPENDENCIES.md)): `tracy-client` (behind a feature). Any other crate needs owner approval first.

## Current Implementation Status

`EXISTS` (logging facade and timing scopes). `#![forbid(unsafe_code)]`; `Cargo.toml` declares no dependencies (std only) and one feature, `timing` (off by default). The root `spawn-engine` is the only consumer: it enables `timing` through its default `profiling` feature, logs every runtime diagnostic through the facade and wraps each composition-loop iteration in the `frame_scopes` names.

**Logging** (`src/level.rs`, `src/log.rs`):

- `Level` (`Error` < `Warn` < `Info` < `Debug` < `Trace`), parsed case-insensitively (`FromStr`).
- `STATIC_MAX_LEVEL` is `Trace` with debug assertions and `Info` without; the macros test it (a constant) and the runtime filter (`max_level`/`set_max_level`, one relaxed atomic, default `Info`) before evaluating any argument, so filtered calls cost nothing and `debug!`/`trace!` compile out of release builds.
- Macros `error!`, `warn!`, `info!`, `debug!`, `trace!` and `log!(level, ...)`: `target: "..."` optional (defaults to `module_path!()`), a format string and arguments, then `; key = value` (`Display`) or `key = ?value` (`Debug`) fields. The record location is the macro call site.
- `Record` borrows everything (pre-parsed `fmt::Arguments`, fields referencing the caller's values); nothing is allocated per record.
- `Sink` (`Send + Sync`), installed once per process with `set_sink`; until then records go to `StderrSink`. `StderrSink` writes one line per record (`write_record` format: `[  uptime s LEVEL target] message key=value ...`) from a per-thread reusable buffer bounded to 4 KiB, one `write` per record. Default output prints no source paths (`Record::location` is available to other sinks).

**Timing** (`src/timing.rs`):

- `scope!("name")` / `ScopeTimer::start` measure to the end of the block (inclusive time) and add to a thread-local `ScopeStats` table (`calls`, `total`, `min`, `max`, `mean`) keyed by the `&'static str` name: no lock, allocation only the first time a thread sees a name.
- `drain_thread_scopes(&mut Vec<ScopeStats>)` appends the calling thread's scopes that ran since the last drain, in first-seen order, and resets them.
- Without `timing`, `ScopeTimer` is a zero-sized type without `Drop`, reads no clock, and draining reports nothing (`TIMING_ENABLED` is `false`).

**Error codes** (`ProfilerError`, located, coded, ADR-0009):

| Code | Kind | Meaning |
| --- | --- | --- |
| `PROF-0001` | `SinkAlreadyInstalled` | `set_sink` was called after a sink was installed |
| `PROF-0002` | `InvalidLevel` | A level name is not `error`, `warn`, `info`, `debug` or `trace` |

**Overhead** (`tests/overhead.rs`, `--release`, opt-in `--ignored`): measured in a 4-vCPU cloud VM (Intel Xeon 2.10 GHz), **not** on the reference hardware: about 100 ns per timing scope with `timing` (two `Instant::now` reads of about 26 ns each, the rest thread-local lookup), about 0.3 ns without it, and under 1 ns for a filtered-out `trace!`. Re-measure on the reference hardware; a `criterion`/`divan` benchmark replaces the test once one is chosen.

**Tests:** unit tests for levels, parsing, record formatting, line-buffer reuse, error reports and scope aggregation (per thread, reset on drain, saturation); `tests/facade.rs` (sink installation and `PROF-0001`, level filtering with no argument evaluation, targets, fields, call-site location); disabled-mode tests run with `cargo test -p spawn-profiler` (no `timing`), enabled-mode with `--features timing` and in the workspace run; doc tests for the crate examples.

Not implemented: counters, file sink, log ring buffer for crash reports, Tracy forwarding, cross-thread aggregation (single-threaded engine until `spawn-jobs`).

## Agent Instructions

- Build only when the first real system needs instrumentation ([root: Engineering Standards](../../AGENTS.md#engineering-standards)); no speculative framework.
- Do not add gameplay-specific metrics.
