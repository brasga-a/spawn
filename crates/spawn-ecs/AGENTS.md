# spawn-ecs

Local rules for `spawn-ecs` (crate). Global rules: [root AGENTS.md](../../AGENTS.md).

## Purpose

Owns the entity-component-system data model: entity identity, component storage, queries, and the infrastructure that runs systems over that data.

## Responsibilities

- Generational entity identifiers and entity lifecycle (spawn/despawn, liveness checks).
- Component storage and archetype/table layout (archetype tables with opt-in sparse sets per component type, [ADR-0011](../../docs/adr/0011-ecs-architecture.md)).
- Queries, filters, change detection, and deferred command buffers.
- System definition, access declaration (read/write sets), and scheduling (split with `spawn-core` accepted in [ADR-0003](../../docs/adr/0003-fixed-step-loop-and-threading.md)); parallel execution through `spawn-jobs` is PLANNED.
- Events/resources scoped to ECS data if a concrete feature requires them.

## Non-Responsibilities

- World lifecycle, active-world management, loading/streaming (`spawn-world`).
- Scene serialization and hierarchy authoring data (`spawn-scene`).
- Runtime type metadata (`spawn-reflect`); script-facing handles and API (`spawn-scripting`).
- Any concrete component such as `Transform`, `Health`, `Weapon`: components belong to the crate that owns the concept; genre components to frameworks.

## Architectural Boundaries

- Depends on no higher-level crate (render, physics, scripting, world, scene). May plausibly depend on `spawn-math` and `spawn-reflect` later; not required.
- `spawn-world`, `spawn-scene`, and domain systems depend on ECS; ECS never depends on them.
- No knowledge of Luau: scripts see generational handles exposed by `spawn-scripting`, never ECS internals.

## Public API Guidelines

- Public surface: entity IDs, component trait/registration, queries, commands, system scheduling. Storage internals stay `pub(crate)`.
- Stale entity IDs are detectable and yield errors/`None`, never UB.
- Access conflicts are expressed in types or checked at scheduling time, not by convention.

## Internal Design Principles

- Data-oriented storage; no per-entity heap allocation in iteration paths; no global locks in hot paths.
- Structural changes are deferred and applied at defined sync points.
- Parallelism must be safe by construction; `unsafe` is permitted for storage internals only with `// SAFETY:` comments and tests (e.g. under Miri).

## Performance and Safety

- Iteration, spawn, and despawn are the benchmarked critical paths; add benches with the first storage implementation.
- Memory growth from untrusted sources (network/scripts creating entities) must be bounded by callers' limits; expose capacity hooks.

## Testing Requirements

- Invariant tests: generation reuse, despawn during iteration, query aliasing rejection.
- Property/model-based tests comparing storage against a naive reference model.
- Concurrency tests for the scheduler; benchmarks for iteration and structural change.

## Governing Decisions

- **Accepted (binding):** [ADR-0011](../../docs/adr/0011-ecs-architecture.md) (ECS architecture), [ADR-0003](../../docs/adr/0003-fixed-step-loop-and-threading.md) (fixed-step loop, tick index, threading), [ADR-0012](../../docs/adr/0012-job-system.md) (job system). Global rules: [INVARIANTS](../../docs/architecture/INVARIANTS.md), [GATES](../../docs/architecture/GATES.md).
- **Proposed (not binding yet; do not implement contrary designs):** [ADR-0021](../../docs/adr/0021-scene-ecs-relationship.md) (scene/ECS relationship).
- **Approved third-party crates** ([DEPENDENCIES](../../docs/DEPENDENCIES.md)): `smallvec`, `arrayvec`, `bitflags`, `rustc-hash` (none used yet); test-only `proptest` (dev-dependency, in use). Any other crate needs owner approval first.

## Current Implementation Status

`EXISTS` (first version). `#![forbid(unsafe_code)]`; `Cargo.toml` declares no normal dependencies (`proptest` dev-dependency only). Modules:

- `entity`: `Entity` (32-bit index + 32-bit generation, `to_bits`/`from_bits`), allocator with LIFO slot reuse, generation bump on despawn, slot retirement at generation `u32::MAX`, `&self` reservation for command buffers, entity limit (`World::set_entity_limit`).
- `component`, `storage`: `Component` (`Send + Sync + 'static`, `const STORAGE: StorageType`), per-world registry; archetype tables of type-erased `Vec<T>` columns (`dyn Any` downcast once per archetype per query), `SparseSet<T>` keyed by entity index. Each column, sparse set and resource sits behind a `RwLock` used only through `try_read`/`try_write`: conflicting live borrows return `ECS-0004` at once instead of aliasing or waiting, and a panic during a mutable borrow poisons only that storage (`ECS-0013`; structural changes check for poisoning before mutating). `World` and `Commands` are `Send + Sync`; entity reservation is an atomic counter.
- `bundle`, `world`, `borrow`: `Bundle` (components, `()`, tuples up to 12, custom impls), `World` (`spawn`, `despawn`, `insert`, `remove`, `get` → `ComponentRef`, `get_mut`, `contains`, resources through `Res` / `ResMut`, `u64` change tick). The guard wrappers exist because the standard library's mapped lock guards are not stable.
- `query`: `QueryData` (`&T`, `&mut T` → `Mut<T>`, `Entity`, tuples) and `QueryFilter` (`With`, `Without`, `Changed`, `Added`, tuples); aliasing rejected at creation (`ECS-0003`, allocation-free check); items are passed to closures (`for_each`, `try_for_each`, `get`, `count`).
- `commands`: `Commands` (spawn with reserved entity, despawn, insert, remove), applied in recording order; bound to one world (`ECS-0011`).
- `schedule`: `SystemDescriptor` (declared `Access`), `Schedule` (ordered stages, `before`/`after`, stable topological order with insertion-order ties, cycle/unknown/contradiction errors), `SystemCtx` (access-checked queries/resources, per-system commands, `last_run` baseline), sync point per stage applying commands in system order, `parallel_batches` from the conflict graph. Execution is single-threaded.
- `error`: `EcsError` / `EcsErrorKind` (`ECS-0001`..`ECS-0013`) with caller location, detail, cause chain and backtrace.

Tests: unit tests, `tests/world_invariants.rs` (lifecycle, generation reuse, stale ids, despawn during iteration via commands, aliasing and borrow conflicts, change detection, limits, determinism), `tests/schedule_determinism.rs` (order, validation, batches, undeclared access, cross-system change detection, sync points), `tests/model_reference.rs` (`proptest` against a naive model), `tests/thread_safety.rs` (`Send + Sync` assertions, shared reads and reservations from several threads, poisoning), doc tests.

Not implemented yet: parallel execution (needs `spawn-jobs`), benchmarks (the benchmark crate, `criterion` or `divan`, is not chosen), query caching of matched archetypes, archetype transition edges, resource change detection, removal detection, `Option<&T>` query data. Spawn/insert/remove allocate a small `Vec` of component ids; command buffers box each command.

## Agent Instructions

- Do not define gameplay components or world/scene types here.
- Follow ADR-0011 for storage, change detection, command buffers and scheduling; deviations need an ADR update first.
- Keep ECS usable without any renderer, physics, or scripting crate (headless).
