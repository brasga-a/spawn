# spawn-assets

Local rules for `spawn-assets` (crate). Global rules: [root AGENTS.md](../../AGENTS.md).

## Purpose

Asset management: stable asset identity, loading, caching, dependency tracking, and hot reload of imported/runtime asset data.

## Responsibilities

- Asset IDs (`EXISTS`: UUID `AssetId` in `.meta` sidecars, derived sub-asset IDs) and `Arc`-shared loaded assets (`EXISTS`); generational runtime handles (`PLANNED`).
- Loading, caching and dependency ordering (`EXISTS`, synchronous `AssetStore`); loader registration and asynchronous loading on `spawn-jobs` (`PLANNED`).
- Hot-reload notification of changed assets (development).
- Asset metadata and versioning; validated load errors naming file, field, reason.
- Import/build pipeline contracts used by `spawn-cli` and `spawn-editor` (pipeline built only when a feature needs it).

## Non-Responsibilities

- Raw file/stream access (`spawn-io`); assets call into it.
- GPU resources, shaders, materials as runtime objects (`spawn-render`); audio devices/mixing (`spawn-audio`); skeleton evaluation (`spawn-animation`). Those crates define their asset *formats' runtime use*; this crate manages identity and lifecycle.
- Scene structure (`spawn-scene`) and world loading coordination (`spawn-world`).

## Architectural Boundaries

- Depends on `spawn-io` (`EXISTS`); must not depend on render, physics, audio, world, scene, or scripting. Domain crates register loaders with it (dependency inversion), not the other way round.
- No editor-only logic in the runtime crate.

## Public API Guidelines

- Typed handles; loading state (pending/ready/failed) is observable.
- Callers never see partially initialized assets.

## Internal Design Principles

- Loading is off the simulation thread; completion applied at sync points.
- Content-addressed or ID-based identity decision must be recorded here when made.

## Performance and Safety

- Asset files are untrusted: size limits, bounds-checked parsing, no panics.
- Memory budgets and eviction policy are explicit.

## Testing Requirements

- Headless tests with in-memory sources: dedup, dependency order, failure propagation, reload.
- Concurrency tests for async loads; fuzzing of loader inputs.

## Governing Decisions

- **Accepted (binding):** [ADR-0015](../../docs/adr/0015-asset-pipeline.md) (asset pipeline), [ADR-0013](../../docs/adr/0013-declarative-data-format.md) (data format), [ADR-0012](../../docs/adr/0012-job-system.md) (job system). Global rules: [INVARIANTS](../../docs/architecture/INVARIANTS.md), [GATES](../../docs/architecture/GATES.md).
- **Proposed (not binding yet; do not implement contrary designs):** [ADR-0020](../../docs/adr/0020-memory-strategy.md) (memory strategy), [ADR-0024](../../docs/adr/0024-packages-and-game-extensions.md) (packages and extensions).
- **Approved third-party crates** ([DEPENDENCIES](../../docs/DEPENDENCIES.md)): `uuid`, `blake3`, `lz4_flex`, `bytemuck`, `zstd` or ruzstd, `serde`, `ron`. Any other crate needs owner approval first.

## Current Implementation Status

`EXISTS` (ADR-0015 first version): `#![forbid(unsafe_code)]`; depends on `spawn-io`, `uuid` (`std`), `blake3` (`pure`: portable Rust only, no C/assembly; `blake3` still declares `cc` as a build dependency but compiles nothing with it), `serde` (`std`, `derive`) and `ron`; dev-dependency `proptest`. Domain payload layouts (texture, mesh) belong to their owning crate (`spawn-render`); this crate owns identity, the envelope, the cache key, the catalog and loading.

| Item | Module | Notes |
| --- | --- | --- |
| `AssetId`, `AssetKind` | `id` | 128-bit UUID, hyphenated text in RON; `from_entropy` (BLAKE3-hashed entropy shaped as UUID v4, no OS randomness crate), `derive(kind, index)` (deterministic UUID v8 for sub-assets such as the textures of a glTF) |
| `AssetMeta`, `ImporterSettings`, `GltfImportSettings`, `TextureEncoding`, `META_VERSION`, `META_EXTENSION`, `MAX_META_BYTES` | `meta` | `<source>.meta` RON sidecar: `version`, `id`, importer settings; unknown fields and other versions are errors (`SPN-INV-080`) |
| `CookedAssetHeader`, `CookedAssetView`, `CacheKey`, `encode_cooked_asset`, `decode_cooked_asset`, `cooked_file_name`, `COOKED_ASSET_*`, `MAX_ASSET_DEPENDENCIES`, `MAX_COOKED_ASSET_BYTES` | `cooked` | `<id>.spnasset`: 80-byte header (`SPNASSET` magic, version, kind, ID, 32-byte cache key, dependency count, payload length) + 16-byte dependency IDs + payload (always 16-byte aligned); `CacheKey::compute` is length-prefixed BLAKE3 over sources, `.meta` and cooker version; decode checks every length before use |
| `AssetCatalog`, `CatalogEntry`, `CATALOG_FILE_NAME`, `CATALOG_VERSION`, `MAX_CATALOG_BYTES` | `catalog` | `catalog.ron` index of a cook output (source, ID, kind, name) for tools |
| `AssetStore`, `AssetStoreConfig`, `LoadedAsset`, `DEFAULT_MAX_*` | `store` | Synchronous loads through any `spawn_io::ByteSource`: deduplicated by ID (`Arc`), per-asset and resident byte budgets (`AST-0006`), ID/kind checks, `load_with_dependencies` (dependencies first, cycles `AST-0005`), `evict_unused` |
| `AssetError`, `AssetErrorKind` | `error` | Boxed, located, coded; names file, field and reason (`SPN-INV-081`) |

**Error codes:**

| Code | Kind | Meaning |
| --- | --- | --- |
| `AST-0001` | `InvalidMeta` | Malformed `.meta` sidecar or catalog (RON error, unknown field, version) |
| `AST-0002` | `InvalidCookedAsset` | Corrupt, truncated, oversized or wrong-version cooked file |
| `AST-0003` | `SourceReadFailed` | The byte source could not read the file (cause: `IO-*`) |
| `AST-0004` | `AssetMismatch` | Cooked file's ID or kind differs from the one requested |
| `AST-0005` | `DependencyCycle` | Dependency graph has a cycle |
| `AST-0006` | `BudgetExceeded` | Asset or resident bytes exceed `AssetStoreConfig` |
| `AST-0007` | `InvalidAssetId` | Text is not a UUID |

Not implemented: asynchronous loading (needs `spawn-jobs`), hot reload, packages/archives, compression (`lz4_flex`, `zstd`), generational handles, migrations of older `.meta` versions.

## Agent Instructions

- Do not implement format-specific decoding for other subsystems here.
- Reuse `spawn-io` for access; do not call `std::fs` directly in this crate once `spawn-io` exists.
