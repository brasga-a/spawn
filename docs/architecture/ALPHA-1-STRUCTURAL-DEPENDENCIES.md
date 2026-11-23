# Alpha 1 structural dependencies

Graph A is a snapshot of the workspace at `0244e35` plus the documented dependency plan. **A → B means A depends on B.** Solid arrows are verified direct Cargo dependencies, thick arrows are `PLANNED` direct candidates in the technical design or owning guide, and dashed arrows are conditional or disputed. “Planned” describes an architectural direction. Each new Cargo edge still needs a consumer and review under G2. Member labels omit the `spawn-` prefix. The graph includes the 22 current members and two explicitly marked nonmembers. [Workspace manifest](../../Cargo.toml#L1-L10) · [Dependency plan](DESIGN.md#2-crate-dependency-plan) · [Gates](GATES.md#g2--special-changes)

```mermaid
flowchart LR
  engine["engine (root)"]
  cli["cli"]
  math["math"]
  core["core"]
  platform["platform"]
  input["input"]
  render["render"]
  profiler["profiler"]
  jobs["jobs (planned nonmember)"]
  reflect["reflect"]
  io["io"]
  assets["assets"]
  ecs["ecs"]
  scene["scene"]
  world["world"]
  physics["physics"]
  animation["animation"]
  audio["audio"]
  network["network"]
  ui["ui"]
  scripting["scripting"]
  editor["editor"]
  mcp["mcp"]
  packages["packages (proposed nonmember)"]

  engine --> core
  engine --> input
  engine --> math
  engine -->|"Linux enables wayland"| platform
  engine -->|"Linux enables vulkan"| render
  input --> core
  input --> platform
  render --> math
  cli --> render

  io ==> profiler
  ecs ==> math
  ecs ==> reflect
  ecs ==> jobs
  ecs ==> profiler
  assets ==> io
  assets ==> jobs
  assets ==> profiler
  scene ==> math
  scene -.-> reflect
  scene -.->|"asset ID ownership open"| assets
  scene -.->|"disputed"| ecs
  scene -.-> io
  world ==> ecs
  world ==> scene
  world -.-> reflect
  world ==> assets
  world ==> core
  render ==> assets
  render ==> profiler
  physics ==> math
  physics ==> jobs
  physics ==> profiler
  animation ==> math
  animation ==> assets
  audio ==> math
  audio ==> assets
  network -.-> math
  network -.-> ecs
  network -.-> reflect
  network -.-> core
  ui ==> math
  ui -.-> input
  scripting -.-> ecs
  scripting -.-> math
  scripting -.-> reflect
  scripting -.-> assets
  packages -.-> io
  packages -.-> assets
  cli -.-> scene
  editor ==> reflect
  editor -.-> scene
  mcp -.-> editor
```

## Dependency matrix

### Verified workspace edges

Each row represents one direct normal edge. All nine specify `default-features = false`. The two additional Linux target declarations augment existing edges with native features. Core and Platform are reachable through Input and Math through Render, but the root also uses each directly. CLI → Math is the only workspace source/target pair reachable solely by transitivity, through Render. The other 15 members have empty dependency tables and doc-comment-only libraries. [Root verified inventory](../../AGENTS.md#subsystem-responsibility-map) · [Root dependency declarations](../../Cargo.toml#L59-L77)

| Source | Target | Type | Justification | Evidence | Status |
| --- | --- | --- | --- | --- | --- |
| Engine | Core | Normal | Fixed-step clock and tick orchestration. | [Manifest](../../Cargo.toml#L59-L64) · [Session imports](../../src/runtime.rs#L17-L24) | EXISTS |
| Engine | Input | Normal | Native events feed semantic sampling at ticks. | [Manifest](../../Cargo.toml#L59-L64) · [Session imports](../../src/runtime.rs#L17-L24) | EXISTS |
| Engine | Math | Normal | Camera pose, world positions and procedural mesh transforms. | [Manifest](../../Cargo.toml#L59-L64) · [Camera imports](../../src/camera.rs#L23-L30) · [Scene imports](../../src/scene.rs#L12-L13) | EXISTS |
| Engine | Platform | Normal + Linux feature | Window/event types on all targets. Linux selects the Wayland implementation. | [Manifest](../../Cargo.toml#L59-L77) · [Native selection](../../src/native.rs#L18-L54) | EXISTS |
| Engine | Render | Normal + Linux feature | Presentation and mesh/shader descriptors. Linux selects Vulkan. | [Manifest](../../Cargo.toml#L59-L77) · [Session imports](../../src/runtime.rs#L17-L24) · [Native selection](../../src/native.rs#L43-L58) | EXISTS |
| Input | Core | Normal | Commands carry Core's tick index. | [Manifest](../../crates/spawn-input/Cargo.toml#L11-L13) · [Command type](../../crates/spawn-input/src/command.rs#L8-L25) | EXISTS |
| Input | Platform | Normal | Input consumes raw event vocabulary without selecting Wayland. | [Manifest](../../crates/spawn-input/Cargo.toml#L11-L13) · [Input state](../../crates/spawn-input/src/state.rs#L7-L15) | EXISTS |
| Render | Math | Normal | Mesh and view descriptors use Spawn math for camera-relative coordinates. | [Manifest](../../crates/spawn-render/Cargo.toml#L19-L23) · [Mesh types](../../crates/spawn-render/src/mesh.rs#L6-L15) | EXISTS |
| CLI | Render | Normal | Offline shader cook writes the runtime-owned binary/reflection contract with Vulkan disabled in isolation. | [Manifest](../../tools/spawn-cli/Cargo.toml#L15-L18) · [Cooker](../../tools/spawn-cli/src/shaders.rs#L10-L16) | EXISTS |

### External dependencies and nonmember test tooling

This is the direct boundary. Use target-filtered `cargo tree` for third-party transitive resolution and [DEPENDENCIES](../DEPENDENCIES.md) for crate approval and license status. Workspace pins do not activate features or create edges.

| Source | Target | Type | Justification | Evidence | Status |
| --- | --- | --- | --- | --- | --- |
| Math | `libm` | Normal | Deterministic transcendental subset. | [Manifest](../../crates/spawn-math/Cargo.toml#L11-L17) · [ADR-0010](../adr/0010-math-library.md#decision) | EXISTS |
| Platform | `raw-window-handle`, `rustix`, `wayland-client`, `wayland-protocols` | Optional normal via `wayland`. The last three are Linux-only. | Surface interoperability, event polling and Wayland protocols. | [Manifest](../../crates/spawn-platform/Cargo.toml#L11-L30) | EXISTS |
| Render | `ash`, `bytemuck`, `raw-window-handle` | Optional normal, `vulkan` | Private Vulkan bindings and GPU byte conversion, plus window handle interoperability. | [Manifest](../../crates/spawn-render/Cargo.toml#L11-L23) · [Render guide](../../crates/spawn-render/AGENTS.md#current-implementation-status) | EXISTS |
| CLI | `clap`, `rspirv` | Normal | Command parsing and SPIR-V reflection. | [Manifest](../../tools/spawn-cli/Cargo.toml#L15-L18) · [CLI guide](../../tools/spawn-cli/AGENTS.md#current-implementation-status) | EXISTS |
| Engine, Math, Render, CLI | `insta` and `proptest` for all, plus `glam` in Math and `arbitrary` in Render | Dev | Snapshots and properties, Math's test oracle, Render's input-generation tooling. | [Engine](../../Cargo.toml#L66-L68) · [Math](../../crates/spawn-math/Cargo.toml#L14-L17) · [Render](../../crates/spawn-render/Cargo.toml#L25-L28) · [CLI](../../tools/spawn-cli/Cargo.toml#L20-L22) | EXISTS |
| Platform | `raw-window-handle`, Linux-only `rustix` and `wayland-client` | Dev | Standalone window smoke example and backend test support. | [Manifest and example target](../../crates/spawn-platform/Cargo.toml#L34-L43) | EXISTS |
| CLI | Pinned `slangc` executable | Offline process, outside Cargo | Source shader compilation. | [ADR-0014](../adr/0014-shader-toolchain.md#decision) · [CLI guide](../../tools/spawn-cli/AGENTS.md#current-implementation-status) | EXISTS |
| Standalone Render fuzz package | Render without Vulkan, `arbitrary`, `libfuzzer-sys` | Normal in excluded workspace, development use | Coverage-guided cooked-shader parsing under G2. | [Fuzz manifest](../../crates/spawn-render/fuzz/Cargo.toml) · [CI fuzz job](../../.github/workflows/ci.yml#L51-L74) | EXISTS |

No workspace member declares a direct Cargo build dependency or a `build.rs`. External build-script or proc-macro dependencies in resolved package trees are separate from member declarations. Win32 and WASAPI support will need their own feature and dependency review. Approvals for future bindings do not show up as present Cargo edges. [Platform ADR](../adr/0001-in-house-platform-layer.md#decision-owner-direction) · [Audio ADR](../adr/0006-in-house-audio.md#decision) · [Approved dependency list](../DEPENDENCIES.md)

### Planned and conditional workspace relationships

Rows with several targets apply the stated justification in target order. The scoped role is a reason an edge could be added. The development and integration graphs determine which capabilities are needed by Alpha.

| Source | Target | Type | Justification | Evidence | Status |
| --- | --- | --- | --- | --- | --- |
| IO | Profiler | Planned direct | Capture IO observability where actual instrumentation needs it. | [Design plan](DESIGN.md#2-crate-dependency-plan) · [Profiler guide](../../crates/spawn-profiler/AGENTS.md#responsibilities) | PLANNED |
| ECS | Math, Reflect | Planned direct candidates | Math types and component metadata are documented candidates. Keep generic storage and its public APIs independent of concrete gameplay component types. | [ECS guide](../../crates/spawn-ecs/AGENTS.md#architectural-boundaries) · [Design plan](DESIGN.md#2-crate-dependency-plan) | PLANNED |
| ECS | Jobs, Profiler | Planned direct | Nonconflicting system execution uses Jobs. Scheduler timing may use Profiler. | [ADR-0011](../adr/0011-ecs-architecture.md#decision) · [Design plan](DESIGN.md#2-crate-dependency-plan) | PLANNED |
| Assets | IO, Jobs, Profiler | Planned direct | Read cooked bytes, dispatch background loads and expose load/resource diagnostics. | [ADR-0015](../adr/0015-asset-pipeline.md#L31-L35) · [Design plan](DESIGN.md#2-crate-dependency-plan) | PLANNED |
| Scene | Math | Planned direct candidate | Serialized transform data follows engine spatial conventions. | [Scene guide](../../crates/spawn-scene/AGENTS.md#architectural-boundaries) · [ADR-0010](../adr/0010-math-library.md#decision) | PLANNED |
| Scene | Reflect | Conditional direct | Resolve versioned component identifiers using metadata under the proposed scene design. | [ADR-0021](../adr/0021-scene-ecs-relationship.md#consequences) | Proposed |
| Scene | Assets, IO | Conditional direct candidates | Asset references need a shared ID type. Direct Assets ownership and a Scene IO consumer are design possibilities, contingent on who supplies archive/scene bytes. | [Scene guide](../../crates/spawn-scene/AGENTS.md#architectural-boundaries) · [IO guide](../../crates/spawn-io/AGENTS.md#architectural-boundaries) · [Design plan](DESIGN.md#2-crate-dependency-plan) | PLANNED, placement open |
| Scene | ECS | Disputed alternative | The ECS guide names Scene as an ECS consumer. The Scene guide and proposed ADR-0021 choose a reflection-mediated alternative. The docs give no authorization to add the disputed edge. | [ECS guide](../../crates/spawn-ecs/AGENTS.md#L24-L27) · [ADR-0021](../adr/0021-scene-ecs-relationship.md#alternatives) | Disputed, absent |
| World | ECS, Scene, Assets, Core | Planned direct candidates | Runtime entities, scene data, asset references and possible Core lifecycle integration. World owns activation and instantiation. | [World guide](../../crates/spawn-world/AGENTS.md#architectural-boundaries) · [Design plan](DESIGN.md#2-crate-dependency-plan) | PLANNED, with scene wiring subject to ADR-0021 |
| World | Reflect | Conditional direct | Resolve registered types at scene-to-entity instantiation. | [ADR-0021](../adr/0021-scene-ecs-relationship.md#consequences) | Proposed |
| Render | Assets, Profiler | Planned direct candidates | Cooked resources/loader registration and renderer diagnostics. The asset-to-GPU handoff can also be composed above both. | [Render guide](../../crates/spawn-render/AGENTS.md#architectural-boundaries) · [Design plan](DESIGN.md#2-crate-dependency-plan) | PLANNED |
| Physics | Math, Jobs, Profiler | Planned direct | Spatial/deterministic math, eventual parallel query or simulation work, and diagnostic timing. | [ADR-0005](../adr/0005-physics-strategy.md#decision) · [ADR-0012](../adr/0012-job-system.md#consequences) · [Design plan](DESIGN.md#2-crate-dependency-plan) | PLANNED |
| Animation | Math, Assets | Planned direct | Pose/transform math and animation data. | [Animation guide](../../crates/spawn-animation/AGENTS.md#architectural-boundaries) | PLANNED, outside mandatory Alpha |
| Audio | Math, Assets | Planned direct candidates | Spatialization values and cooked sound data/handles. Higher layers supply gameplay events and any occlusion values. | [Audio guide](../../crates/spawn-audio/AGENTS.md#architectural-boundaries) · [ADR-0006](../adr/0006-in-house-audio.md#decision) | PLANNED |
| Network | Math, ECS, Reflect, Core | Conditional direct candidates | Movement values, replicated state/change tracking, schemas and tick indexing. | [Design plan](DESIGN.md#2-crate-dependency-plan) · [ADR-0016](../adr/0016-networking-and-replication.md#decision) | Proposed, outside mandatory Alpha |
| UI | Math, Input | Planned / conditional direct candidates | Layout math and input routing if required by the chosen HUD model. A display-only HUD can receive game state without routing input. | [UI guide](../../crates/spawn-ui/AGENTS.md#architectural-boundaries) · [Pending designs](DECISIONS.md#areas-without-an-adr) | PLANNED, with Input conditional |
| Scripting | ECS, Math, Reflect, Assets | Conditional direct candidates | Controlled engine access, math values, registered metadata and script assets. | [Scripting guide](../../crates/spawn-scripting/AGENTS.md#architectural-boundaries) · [ADR-0017](../adr/0017-luau-scripting-runtime.md#decision) | Proposed, outside mandatory Alpha |
| Packages | IO, Assets | Conditional direct candidates | Archive mounts and asset-ID-based content resolution under the extension model. | [Design plan](DESIGN.md#2-crate-dependency-plan) · [ADR-0024](../adr/0024-packages-and-game-extensions.md#packages) | Proposed nonmember |
| CLI | Scene | Conditional direct candidate | Offline validation and cooking can share scene definitions when the representation is approved. | [Scene guide](../../crates/spawn-scene/AGENTS.md#architectural-boundaries) · [ADR-0021](../adr/0021-scene-ecs-relationship.md#decision) | PLANNED, representation open |
| Editor | Reflect, Scene | Planned / conditional direct | Inspectors use type metadata. Authored scene tools need a stable scene representation. | [Editor guide](../../tools/spawn-editor/AGENTS.md#architectural-boundaries) · [Scene guide](../../crates/spawn-scene/AGENTS.md#architectural-boundaries) | PLANNED, outside mandatory Alpha |
| MCP | Editor | Conditional direct candidate | Tool calls may use editor APIs when a feature needs them. The MCP design and other API consumers remain open. | [MCP guide](../../tools/spawn-mcp/AGENTS.md#architectural-boundaries) · [Pending designs](DECISIONS.md#areas-without-an-adr) | PLANNED, outside mandatory Alpha |

### Integration relationships with open Cargo wiring

| Source | Target | Type | Justification | Evidence | Status |
| --- | --- | --- | --- | --- | --- |
| Runtime composition | Added engine capabilities | API selection | A native executable and a simulation-only build can select different subsystems. The shape of the external composition API is unresolved. | [Design plan](DESIGN.md#2-crate-dependency-plan) · [Headless rule](INVARIANTS.md#layering-and-dependencies) | PLANNED |
| CLI cook, IO mounts, runtime load | Shared formats | Artifact contract | The cooker and loader must agree on bytes, IDs and versions. Concrete Cargo edges follow placement of the shared format definitions. | [ADR-0015](../adr/0015-asset-pipeline.md#decision) | PLANNED |
| Editor | CLI cooking implementation | Reuse contract | ADR-0015 assigns cooking to CLI and calls for reuse by Editor. The shared-code placement is open under the CLI boundary rule. | [ADR-0015](../adr/0015-asset-pipeline.md#consequences) · [CLI guide](../../tools/spawn-cli/AGENTS.md#architectural-boundaries) | PLANNED |
| UI, Editor | Render | Presentation contract | Submit public render-facing data without backend internals. Higher composition can own the bridge. | [Render guide](../../crates/spawn-render/AGENTS.md#architectural-boundaries) · [UI guide](../../crates/spawn-ui/AGENTS.md#architectural-boundaries) | PLANNED |
| Runtime | Platform and Render | Window handle interoperability | The two library crates share `raw-window-handle` at the surface boundary. | [ADR-0004](../adr/0004-in-house-graphics-api.md#detailed-decisions-owner-confirmed) · [Native composition](../../src/native.rs) | EXISTS on Wayland, PLANNED on Win32 |
| External Rust game, optional FPS framework | Public engine contracts | External consumption | The game needs simulation and native composition. A reusable framework is optional and, if approved, depends only on infrastructure. | [Root layers](../../AGENTS.md#layers-and-boundaries) · [ADR-0022](../adr/0022-repository-layout.md#decision) | PLANNED, layout proposed |

ADR-0023 services are proposed nonmembers outside Alpha. Their package names and isolation boundary are recorded in the ADR. They add no present workspace edges. [ADR-0023](../adr/0023-platform-services-integration.md#decision)

## Cycle and coupling review

The nine actual edges and the displayed candidate overlay are acyclic. The overlay includes the disputed Scene → ECS edge for visibility and does not select an outcome. Cycles would arise if ECS or concrete gameplay schema providers also depended back on Scene, or if Assets imported domain loaders while Render, Audio or Scene depended on Assets. Keep loader registration at a consumer and scene instantiation in World. Keep GPU/window and physics/audio pairings at their approved boundaries. Native feature unification in a composition build is observable in Cargo but does not reverse a dependency edge. Test feature isolation with separate consumer roots. [Layering invariants](INVARIANTS.md#layering-and-dependencies) · [Architectural findings](ALPHA-1-FINDINGS.md)
