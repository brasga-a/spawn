# Alpha 1 development precedence

Graph B orders capabilities needed by the [Alpha 1 baseline](../architecture/ALPHA-1-FINDINGS.md#baseline-comparison). **A → B means A depends on B.** An arrow gates the dependent capability's completion or durable contract. Engineers can build against fixtures before the prerequisite implementation is complete. IDs are provisional and carry no dates or milestone status. B00 is the verified starting point. Every other node is a proposed planning activity. The integration graph picks up the work at subsystem boundaries. [Structural graph](../architecture/ALPHA-1-STRUCTURAL-DEPENDENCIES.md) · [Integration graph](ALPHA-1-INTEGRATION-DEPENDENCIES.md)

```mermaid
flowchart RL
  B00["B00 Milestones 1 and 2 baseline"]
  B01["B01 Scene ownership decision"]
  B02["B02 External Rust consumption decision"]
  B03["B03 Base archive decision"]
  B04["B04 HUD and text boundary"]
  B05["B05 Asset identity and cooked contracts"]
  B06["B06 Cooked audio decision"]
  B07["B07 Job and completion contract"]
  B08["B08 Bounded byte access and mounts"]
  B09["B09 Diagnostics hooks and basic observability"]
  B10["B10 ECS storage and serial scheduler"]
  B11["B11 Job execution"]
  B12["B12 Versioned type registry"]
  B13["B13 Declarative and cooked scene data"]
  B14["B14 World lifecycle and instantiation"]
  B15["B15 Runtime asset registry and loading"]
  B16["B16 Offline asset cooking"]
  B17["B17 Base archive writer and mount reader"]
  B18["B18 Collision, queries and kinematic controller"]
  B19["B19 Textured materials and basic lighting"]
  B20["B20 HUD layout and draw data"]
  B21["B21 Mixer and null output"]
  B22["B22 PipeWire output"]
  B23["B23 WASAPI output"]
  B24["B24 Win32 window and raw input"]
  B25["B25 Vulkan Win32 WSI"]
  B26["B26 Job-backed ECS scheduling"]
  B27["B27 Cooked sound writer and reader"]
  B28["B28 Mixer to device output boundary"]
  B29["B29 External runtime and feature selection"]
  B30["B30 Distribution scope decision"]
  B31["B31 Linux artifact build path"]
  B32["B32 Windows artifact build path"]

  B10 --> B00
  B11 --> B07
  B12 --> B01
  B13 --> B12
  B13 --> B05
  B14 --> B10
  B14 --> B13
  B15 --> B05
  B15 --> B08
  B15 --> B11
  B16 --> B00
  B16 --> B05
  B17 --> B03
  B17 --> B08
  B18 --> B00
  B19 --> B00
  B19 --> B05
  B20 --> B04
  B21 --> B28
  B22 --> B28
  B23 --> B28
  B24 --> B00
  B25 --> B00
  B26 --> B10
  B26 --> B11
  B27 --> B05
  B27 --> B06
  B29 --> B00
  B29 --> B02
  B31 --> B02
  B32 --> B02
```

## Capability and prerequisite matrix

The scene branch models the reflection-mediated approach in **Proposed** ADR-0021. B01 must select the approved relationship before B12/B13 commit to that approach. Revisit those dependencies if the decision changes. B30 is independently actionable and only feeds the conditional public distribution path in Graph C. [Decision register](../architecture/DECISIONS.md#pending-decisions) · [Architectural findings](../architecture/ALPHA-1-FINDINGS.md#decisions-and-unresolved-contracts)

| ID | Capability or decision | Direct prerequisites and reason |
| --- | --- | --- |
| B00 | Fixed-step clock, math conventions and deterministic subset, semantic input, Wayland, Vulkan and Slang cook. | Verified basis for tick, input, spatial, mesh/shader and native contracts. [Foundation exit](../foundation/VERIFICATION.md#exit-gate) · [First 3D exit](../first-3d/VERIFICATION.md#exit-gate) |
| B01 | Resolve Scene/ECS dependency and durable scene instantiation contract, including transform component ownership. | Owner decision before the first scene file. Generic ECS and reflection experiments can start independently. [ADR-0021](../adr/0021-scene-ecs-relationship.md#decision) · [Discrepancy F2](../architecture/ALPHA-1-FINDINGS.md#discrepancies-and-implementation-gaps) |
| B02 | External project consumption, public Rust composition, version pin and optional framework placement. | Resolve the relevant part of Proposed ADR-0022 and the pending first external consumption/release design. The agreed path must select headless and native configurations. [ADR-0022](../adr/0022-repository-layout.md#decision) · [Pending designs](../architecture/DECISIONS.md#areas-without-an-adr) |
| B03 | Base archive layout, compression choice and writer/mount ownership. | ADR-0015 leaves archive format open. The wider extension model is a separate owner choice. [ADR-0015](../adr/0015-asset-pipeline.md#L31-L35) · [ADR-0024](../adr/0024-packages-and-game-extensions.md#packages) |
| B04 | First HUD draw/text ownership and renderer-facing data boundary. | Pending UI design. Decide the producer and consumer of the handoff before committing representation. [UI guide](../../crates/spawn-ui/AGENTS.md#architectural-boundaries) · [Pending designs](../architecture/DECISIONS.md#areas-without-an-adr) |
| B05 | Asset IDs, versioned cooked envelope and minimum shared domain payload contracts. | Early cross-team contract for cooker/loader fixtures and offline validation. Record material/texture conventions and ownership of format definitions before fixing binary layouts. [ADR-0013](../adr/0013-declarative-data-format.md#decision) · [ADR-0015](../adr/0015-asset-pipeline.md#decision) |
| B06 | Source versus cooked audio representation and decoder location. | Resolve the invariants/ADR wording before standardizing a writer or runtime decoder. [Discrepancy F7](../architecture/ALPHA-1-FINDINGS.md#discrepancies-and-implementation-gaps) |
| B07 | Jobs execution, priority, wait/completion and deterministic result-application boundary. | Accepted Jobs ADR supplies direction. Define the consumer-facing contract before ECS and asset integration. [ADR-0012](../adr/0012-job-system.md#decision) |
| B08 | Bounded headless byte reads, streams and virtual mounts. | IO can start with loose-file and in-memory fixtures with archive format work in parallel. [IO guide](../../crates/spawn-io/AGENTS.md#responsibilities) |
| B09 | Basic observability and typed diagnostic handoffs for new runtime systems. | Follow ADR-0009 and the root instrumentation rule. A composition-installed hook can serve foundational crates without reversing their dependency direction. [ADR-0009](../adr/0009-error-handling-and-diagnostics.md#diagnostics) · [Profiler guide](../../crates/spawn-profiler/AGENTS.md#architectural-boundaries) |
| B10 | Generational ECS identity, storage, queries, ordered serial execution and structural sync points. | B00 supplies the tick contract. Entity and command-buffer tests can run before any job executor or scene implementation. [ADR-0011](../adr/0011-ecs-architecture.md#decision) |
| B11 | Shared job runner with the accepted inline reproduction mode and background work support. | B07 sets the execution boundary. Preserve the worker, priority and result-ordering decisions. [ADR-0012](../adr/0012-job-system.md#decision) |
| B12 | Rust registration and reflection for stable component identifiers and versioned metadata. | B01 selects the durable registry/scene boundary. Independently prototype metadata operations with synthetic types. [Reflect guide](../../crates/spawn-reflect/AGENTS.md#responsibilities) · [ADR-0021](../adr/0021-scene-ecs-relationship.md#decision) |
| B13 | Declarative scene hierarchy and validation, with a cooked read/write representation. | B12 supplies type identifiers and serialized records. B05 supplies stable asset identity and the cooked envelope. [ADR-0013](../adr/0013-declarative-data-format.md#decision) · [ADR-0021](../adr/0021-scene-ecs-relationship.md#decision) |
| B14 | World lifecycle and instantiate scene data into runtime entities. | B10 supplies entity storage and structural application. B13 supplies the scene format and registry seam. World lifecycle fixtures can begin earlier. [World guide](../../crates/spawn-world/AGENTS.md#responsibilities) · [ADR-0021](../adr/0021-scene-ecs-relationship.md#decision) |
| B15 | Registry, handles, validation and async loading of cooked data. | B05 gives identity and format, B08 byte access, B11 background jobs. Apply completion at defined sync points. [ADR-0015](../adr/0015-asset-pipeline.md#L31-L35) |
| B16 | Offline import/cook for mesh, texture, material and gameplay definition data, extending the existing tool path. | B00 supplies the working shader cooker. B05 supplies shared written layouts. B13 and B27 cover scene and audio payloads. Importers can develop independently with fixtures. [CLI guide](../../tools/spawn-cli/AGENTS.md#responsibilities) · [ADR-0015](../adr/0015-asset-pipeline.md#decision) |
| B17 | Headless archive writer and runtime mount reader. | B03 settles shared layout, B08 supplies the mount boundary. Test opaque cooked-byte fixtures before the game pack is complete. [ADR-0015](../adr/0015-asset-pipeline.md#L31-L35) |
| B18 | Genre-neutral collision data, queries and kinematic controller mechanism. | B00 gives spatial and deterministic math. Use analytic and fixture geometry while cooking and scene work proceed. [ADR-0005](../adr/0005-physics-strategy.md#decision) |
| B19 | Vulkan image resources, shader bindings, textured materials and basic lighting. | B00 provides the private RHI, mesh/depth paths and shader-layout codec. B05 supplies payload agreement. GPU work can start with synthetic textures before CLI/load integration. [Render guide](../../crates/spawn-render/AGENTS.md#responsibilities) · [Discrepancy F5](../architecture/ALPHA-1-FINDINGS.md#discrepancies-and-implementation-gaps) |
| B20 | Game-fed HUD and render-facing draw data. | B04 supplies the text and draw-data agreement. Test layout and game-facing state with fixtures. [UI guide](../../crates/spawn-ui/AGENTS.md#responsibilities) |
| B21–B23 | Mixer/voice path with null output, PipeWire output and WASAPI output, respectively. | Each uses B28's output boundary. Native output can use a test signal before the mixer is complete. [ADR-0006](../adr/0006-in-house-audio.md#decision) |
| B24 | Win32 window, pump and raw event translation. | B00 supplies established raw event semantics and Linux examples for parity checks. [ADR-0001](../adr/0001-in-house-platform-layer.md#decision-owner-direction) · [Platform guide](../../crates/spawn-platform/AGENTS.md#architectural-boundaries) |
| B25 | Vulkan Win32 surface and presentation path. | B00 supplies Vulkan and the existing window handle adapter. A Win32 handle fixture can exercise it without waiting for B24. [ADR-0004](../adr/0004-in-house-graphics-api.md#detailed-decisions-owner-confirmed) · [Current surface match](../../crates/spawn-render/src/vulkan/surface.rs#L23-L40) |
| B26 | ECS scheduler wired to Jobs with deterministic structural application. | B10 supplies scheduler ordering and read/write rules, B11 execution. Parallel runtime rollout still follows the measurement stages in ADR-0003. [ADR-0011](../adr/0011-ecs-architecture.md#decision) · [ADR-0003](../adr/0003-fixed-step-loop-and-threading.md#threading) |
| B27 | Offline writer and runtime reader of cooked sound data. | B05 gives format/IDs and B06 decides payload and decoder boundaries. Exercise fixtures before native device output. [ADR-0006](../adr/0006-in-house-audio.md#decision) · [ADR-0015](../adr/0015-asset-pipeline.md#decision) |
| B28 | Backend-facing audio buffer and lifecycle agreement. | Independently define mixer/device ownership at the real-time boundary. [Audio guide](../../crates/spawn-audio/AGENTS.md#performance-and-safety) |
| B29 | A reusable external Rust initialization/composition path with selectable native backends. | B02 selects the external consumer surface. B00 provides the existing loop/input seam. Its demo-bound entry point needs an external integration path. [Root exports](../../src/lib.rs#L25-L39) · [Discrepancy F4](../architecture/ALPHA-1-FINDINGS.md#discrepancies-and-implementation-gaps) |
| B30 | Confirm whether Alpha distribution is public. | The audience determines whether G4 is triggered on top of the two platform artifact checks. [Gate G4](../architecture/GATES.md#g4--release) |
| B31–B32 | Linux and Windows x86-64 release build and artifact staging paths, respectively. | B02 sets the engine version pin and external build choices. Establish toolchains, artifact layout and smoke environments using sample executables while native subsystems advance. [ADR-0007](../adr/0007-toolchain-lints-and-ci.md#decision) · [Current CI](../../.github/workflows/ci.yml#L13-L42) · [Platform invariants](../architecture/INVARIANTS.md#platforms-and-hardware) |

## Recommended development sequence

The earliest dependency waves below follow the graph, with the verified baseline in wave 0. IDs left to right within a wave give one valid topological order. Work can start against agreed interfaces whenever prerequisites for that portion are available. Graph C gives the combined ordering and final convergence. [Integration sequence](ALPHA-1-INTEGRATION-DEPENDENCIES.md#combined-execution-order)

| Wave | Eligible activities | Parallel tracks |
| --- | --- | --- |
| 0 | B00 | Reuse the recorded baseline and existing headless tests. |
| 1 | B01–B10, B18, B24–B25, B28, B30 | Resolve Scene and external use with the owner. Agree on archive, asset, HUD, audio and Jobs contracts. Start IO, diagnostics, ECS, collision, Win32 window and Vulkan WSI work in parallel. |
| 2 | B11, B12, B16–B17, B19–B23, B27, B29, B31–B32 | Jobs, registry, cook and archive, render and HUD, mixer and audio backends, cooked sound, external runtime and per-target builds. |
| 3 | B13, B15, B26 | Declarative/cooked scene data, async asset load and job-backed ECS scheduler can progress independently. |
| 4 | B14 | World-to-scene instantiation joins Scene/Reflect with ECS. Earlier branches can already be in integration. |

The longest Graph B path is four nodes and three edges, for example `B14 → B13 → B12 → B01`. B13 brings together reflection and asset identity. B11 unlocks both asynchronous content loading and job-backed scheduling. B29 is shared by native and headless external composition. There are no duration estimates or resource allocations from which to infer a schedule critical path.

### Conditional work

- If the selected FPS slice requires simulated rigid bodies, the benchmark and owner-approved dynamics ADR precede their use. The current precedence assumes kinematic movement and spatial queries suffice. [ADR-0005](../adr/0005-physics-strategy.md#deferred-evaluation-rigid-body-dynamics)
- If the base archive requires ADR-0024's extension scheme, owner approval precedes that part of B03/B17. Ordinary cooked archive mounting comes from accepted ADR-0015. [ADR-0015](../adr/0015-asset-pipeline.md#L31-L35) · [ADR-0024](../adr/0024-packages-and-game-extensions.md#acceptance-conditions)
- A reusable FPS framework is contingent on an identified reuse need and the layout decision. The external game owns rules until a reusable boundary is justified. [Root layering](../../AGENTS.md#layers-and-boundaries) · [ADR-0022](../adr/0022-repository-layout.md#decision)
- Functional networking, animation, Luau, the graphical editor, MCP, X11, gamepad support, advanced streaming, mods and platform services have no mandatory predecessor edges. Future network authority and prediction requirements shape the headless simulation boundary now. [Engine invariants](../architecture/INVARIANTS.md#multiplayer-and-trust) · [Alpha baseline](../architecture/ALPHA-1-FINDINGS.md#baseline-comparison)
