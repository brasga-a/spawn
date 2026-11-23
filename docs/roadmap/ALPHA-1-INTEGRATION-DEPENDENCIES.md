# Alpha 1 integration dependencies

Graph C joins subsystem capabilities into Alpha 1. **A → B means A depends on B.** A B-node is an incoming capability, and an I-node is a proposed integration gate. Each gate represents a handoff to demonstrate during later verification. The edges cover file formats, public APIs, backend feature selection and native execution. Dashed arrows mark the conditional public release path. [Development graph](ALPHA-1-DEVELOPMENT-PRECEDENCE.md) · [Structural graph](../architecture/ALPHA-1-STRUCTURAL-DEPENDENCIES.md)

```mermaid
flowchart RL
  B00["B00 Verified baseline"]
  B09["B09 Diagnostics"]
  B14["B14 World instantiation"]
  B15["B15 Runtime asset loading"]
  B16["B16 Offline cooking"]
  B17["B17 Archive writer and reader"]
  B18["B18 Collision and controller"]
  B19["B19 Textures, materials and lighting"]
  B20["B20 HUD draw data"]
  B21["B21 Mixer and null output"]
  B22["B22 PipeWire output"]
  B23["B23 WASAPI output"]
  B24["B24 Win32 platform"]
  B25["B25 Vulkan Win32 WSI"]
  B26["B26 ECS scheduling"]
  B27["B27 Cooked sound writer and reader"]
  B29["B29 External setup and feature selection"]
  B30["B30 Distribution scope"]
  B31["B31 Linux artifact build path"]
  B32["B32 Windows artifact build path"]

  I01["I01 Core and ECS at fixed tick"]
  I02["I02 Reflect, Scene and World"]
  I03["I03 CLI, IO and Assets"]
  I04["I04 Cooked archive handoff"]
  I05["I05 Cooked map to active World"]
  I06["I06 Simulated World with Physics"]
  I07["I07 External headless Rust game"]
  I08["I08 Linux window, input and presentation"]
  I09["I09 Windows window, input and presentation"]
  I10["I10 Assets to Render"]
  I11["I11 UI to presentation"]
  I12["I12 Cooked sound and gameplay event handoff"]
  I13["I13 Linux native audio"]
  I14["I14 Windows native audio"]
  I15["I15 Shared playable game composition"]
  I16["I16 Linux packaged executable"]
  I17["I17 Windows packaged executable"]
  I18["I18 Dual-platform Alpha convergence"]
  I19["I19 Public release, if applicable"]

  I01 --> B00
  I01 --> B09
  I01 --> B26
  I02 --> B14
  I03 --> B15
  I03 --> B16
  I04 --> B17
  I04 --> I03
  I05 --> I02
  I05 --> I03
  I06 --> B18
  I06 --> I01
  I06 --> I02
  I07 --> B29
  I07 --> I05
  I07 --> I06
  I08 --> B00
  I08 --> B29
  I09 --> B24
  I09 --> B25
  I09 --> B29
  I10 --> B19
  I10 --> I03
  I11 --> B00
  I11 --> B20
  I12 --> B21
  I12 --> B27
  I12 --> I03
  I13 --> B22
  I13 --> I12
  I14 --> B23
  I14 --> I12
  I15 --> I07
  I15 --> I10
  I15 --> I11
  I15 --> I12
  I16 --> I04
  I16 --> B31
  I16 --> I08
  I16 --> I13
  I16 --> I15
  I17 --> I04
  I17 --> B32
  I17 --> I09
  I17 --> I14
  I17 --> I15
  I18 --> I16
  I18 --> I17
  I19 -.-> B30
  I19 -.-> I18
```

## Integration gates and evidence

All I-nodes are `PLANNED`. This table describes ownership and evidence to carry forward. The repository's [G0–G4 gates](../architecture/GATES.md) remain binding where they apply, including G2 for new formats and untrusted parsers, G3 for later milestone exits, and G4 before a public build.

| Gate | Direct prerequisites | Handoff to demonstrate | Repository basis |
| --- | --- | --- | --- |
| I01 | B00, B09, B26 | Runtime drives the Core tick and ECS-owned system order. Structural commands apply at sync points, with diagnostics visible through composition. Test with in-memory inputs and jobs in inline mode. | [ADR-0003](../adr/0003-fixed-step-loop-and-threading.md#decision) · [ADR-0011](../adr/0011-ecs-architecture.md#decision) · [ADR-0012](../adr/0012-job-system.md#decision) |
| I02 | B14 | World instantiates validated Scene records into ECS using registered Rust component data via Reflect, assuming the B01 decision. Prove with a scene fixture and no live presentation. | [ADR-0021](../adr/0021-scene-ecs-relationship.md#decision) · [World responsibilities](../../crates/spawn-world/AGENTS.md#responsibilities) |
| I03 | B15, B16 | CLI writes versioned cooked bytes and stable IDs. IO supplies bounded reads and Assets validates, asynchronously loads and resolves handles at sync points. Demonstrate with loose cooked fixtures before using archives. | [ADR-0015](../adr/0015-asset-pipeline.md#decision) · [Assets boundary](../../crates/spawn-assets/AGENTS.md#architectural-boundaries) |
| I04 | B17, I03 | Distribution tooling packages cooked artifacts. IO mounts the archive and Assets locates the same IDs through it. Runtime use of bytes creates no dependency on the tool. Validate archive reading and malformed data against G2. | [ADR-0015](../adr/0015-asset-pipeline.md#L31-L35) · [G2 parser gate](../architecture/GATES.md#untrusted-input-parser-packets-files-assets-packages-script-values) |
| I05 | I02, I03 | CLI writes a cooked map using Scene's format. Assets resolves it and World instantiates it through the selected Scene/Reflect contract. Check cross-references, version mismatches and invalid component data with a representative fixture. | [ADR-0013](../adr/0013-declarative-data-format.md#decision) · [ADR-0021](../adr/0021-scene-ecs-relationship.md#decision) |
| I06 | B18, I01, I02 | Initialize collision state from scene-derived data or registered runtime components. Explicitly ordered systems exercise generic Physics queries and movement at fixed ticks. The higher layer binds Physics results to ECS and World state. | [Physics boundary](../../crates/spawn-physics/AGENTS.md#architectural-boundaries) · [World boundary](../../crates/spawn-world/AGENTS.md#architectural-boundaries) · [ADR-0005](../adr/0005-physics-strategy.md#decision) |
| I07 | B29, I05, I06 | An external Rust project registers game data and produces FPS movement, combat outcomes and basic enemy decisions in a backend-free simulation. Tick-indexed intent, authoritative updates and separate presentation state leave a path for prediction and replay. Compare recorded inputs across both targets where deterministic movement is intended for prediction. | [Root Rust/Luau](../../AGENTS.md#rust-and-luau) · [ADR-0022](../adr/0022-repository-layout.md#decision) · [Headless boundary](../architecture/INVARIANTS.md#layering-and-dependencies) · [Prediction gates](../architecture/GATES.md#simulation-code-used-in-prediction) |
| I08 | B00, B29 | Reuse Wayland raw events and cursor control through Input, and create the Vulkan surface through the public handle boundary in external native composition. Retest relative pointer, focus, resize and shutdown behavior. | [Wayland guide](../../crates/spawn-platform/AGENTS.md#current-implementation-status) · [Native loop](../../src/native.rs) · [First 3D exit](../first-3d/VERIFICATION.md#exit-gate) |
| I09 | B24, B25, B29 | Join the Win32 event pump, the existing semantic input contract and the Vulkan Win32 surface in external native composition. Exercise real resize, focus/cursor behavior and presentation. | [ADR-0001](../adr/0001-in-house-platform-layer.md#decision-owner-direction) · [ADR-0003](../adr/0003-fixed-step-loop-and-threading.md#event-loop-integration) · [ADR-0004](../adr/0004-in-house-graphics-api.md#detailed-decisions-owner-confirmed) |
| I10 | B19, I03 | The runtime resolves cooked mesh, shader, texture and material data and submits compatible GPU resources. Render owns GPU lifetime and shader binding. Use a fixture scene to validate lit output and resource lifecycle independently of game rules. | [Asset loader boundary](../../crates/spawn-assets/AGENTS.md#architectural-boundaries) · [Render guide](../../crates/spawn-render/AGENTS.md#responsibilities) · [ADR-0014](../adr/0014-shader-toolchain.md#decision) |
| I11 | B00, B20 | UI converts game-supplied state to layout/text/draw data consumed by presentation. Use fixture state and public renderer-facing contracts. Keep UI independent of editor widgets and renderer internals. | [UI boundary](../../crates/spawn-ui/AGENTS.md#architectural-boundaries) · [Render boundary](../../crates/spawn-render/AGENTS.md#architectural-boundaries) |
| I12 | B21, B27, I03 | Resolve cooked sound data and feed gameplay event values into bounded mixer commands. A null output lets fixture events exercise the handoff. Higher layers supply any physics-derived occlusion values. | [ADR-0006](../adr/0006-in-house-audio.md#decision) · [Audio boundary](../../crates/spawn-audio/AGENTS.md#architectural-boundaries) |
| I13 | B22, I12 | Send mixer output to PipeWire in Linux native composition and verify the cooked event path on a device. | [ADR-0006](../adr/0006-in-house-audio.md#decision) |
| I14 | B23, I12 | Send mixer output to WASAPI in Windows native composition and verify the cooked event path on a device. | [ADR-0006](../adr/0006-in-house-audio.md#decision) |
| I15 | I07, I10, I11, I12 | Wire the external game's state to extracted camera-relative presentation, HUD feedback and audio events. Simulation stays usable separately. Native input feeds the same intent path through I08/I09 at artifact integration. | [Simulation and presentation](../architecture/INVARIANTS.md#simulation-time-and-determinism) · [Runtime architecture](../architecture/DESIGN.md#3-runtime-architecture) · [Root ownership](../../AGENTS.md#layers-and-boundaries) |
| I16 | B31, I04, I08, I13, I15 | Build the x86-64 Linux release executable and cooked content, run from its distribution directory on Wayland with Vulkan and PipeWire, and record environment and behavior. | [Platform invariants](../architecture/INVARIANTS.md#platforms-and-hardware) · [ADR-0015](../adr/0015-asset-pipeline.md#L31-L35) · [Baseline verification](../first-3d/VERIFICATION.md#exit-gate) |
| I17 | B32, I04, I09, I14, I15 | Build the x86-64 Windows release executable and cooked content, run from its distribution directory on Win32 with Vulkan and WASAPI, and record environment and behavior. Windows check/test jobs cover a different part of this evidence. | [Platform invariants](../architecture/INVARIANTS.md#platforms-and-hardware) · [Windows CI](../../.github/workflows/ci.yml#L34-L42) · [Cross-platform findings](../architecture/ALPHA-1-FINDINGS.md#cross-platform-integration-risks) |
| I18 | I16, I17 | Review both distributable builds, the inherited headless evidence and Alpha requirement coverage together. | [Alpha baseline](../architecture/ALPHA-1-FINDINGS.md#baseline-comparison) · [Milestone exit gate](../architecture/GATES.md#g3--milestone-exit) |
| I19 | B30, I18, conditional | Before public distribution, complete applicable G4 work such as crash reporting, archived symbols, notices and release review. Scope-specific applicability needs a recorded rationale. Start G4 preparation when the audience decision is known. | [Gate G4](../architecture/GATES.md#g4--release) · [ADR-0009](../adr/0009-error-handling-and-diagnostics.md#panics) |

## Alpha 1 traceability matrix

Status is the starting evidence as of `0244e35`. Gates are the first handoffs relevant to each requirement and, where applicable, its final artifact convergence. The [baseline comparison](../architecture/ALPHA-1-FINDINGS.md#baseline-comparison) maps the brief against the existing specifications.

| Alpha requirement | Responsible subsystem or layer | Integration path | Verified starting evidence or gap |
| --- | --- | --- | --- |
| External game entirely in Rust | External game and runtime composition, optional reusable FPS framework | I07, I08/I09, I15, I16/I17 | Root demo crate and Rust API seams exist. External ownership, setup and native/headless selection are open. [Root exports](../../src/lib.rs#L25-L39) · [ADR-0022](../adr/0022-repository-layout.md) |
| ECS, declarative scenes and world management | Core timing, ECS, Jobs, Reflect, Scene and World, with schemas registered by the game | I01/I02, I05, I06/I07 | Core timing is implemented. ECS/Reflect/Scene/World are scaffolds. Scene/ECS ownership awaits B01. [Root inventory](../../AGENTS.md#subsystem-responsibility-map) · [ADR-0021](../adr/0021-scene-ecs-relationship.md) |
| Vulkan 1.3, materials, textures and basic lighting | Render, Math, CLI/Assets, native composition | I10, I08/I09, I15, I16/I17 | Mesh/depth and shader pipeline verified on the Linux baseline. Texture/material bindings, lighting and Win32 surface support are planned. [First 3D exit](../first-3d/VERIFICATION.md#exit-gate) · [Current Vulkan descriptor limit](../../crates/spawn-render/src/vulkan/pipeline.rs#L120-L126) |
| Physics, collision and character movement | Physics/Math mechanisms, ECS/World state, Rust game movement rules | I06, I07 | Math and clock exist. Collision queries and kinematic movement are planned. [ADR-0005](../adr/0005-physics-strategy.md#decision) · [Physics status](../../crates/spawn-physics/AGENTS.md#current-implementation-status) |
| FPS controls, combat and basic enemy behavior | Platform/Input supply intents. The Rust game owns rules and outcomes and uses Physics queries. | I07, I08/I09, I15 | Semantic input and free-camera sampling exist. Rust FPS rules and Win32 input are planned. [Input status](../../crates/spawn-input/AGENTS.md#current-implementation-status) · [Game boundary](../../AGENTS.md#layers-and-boundaries) |
| HUD and audio | UI, Render and Audio with higher-layer state and events, plus PipeWire and WASAPI backends | I11/I12, I13/I14, I15, I16/I17 | UI and Audio are scaffolds. Layout/text and cooked audio decisions remain open. [UI status](../../crates/spawn-ui/AGENTS.md#current-implementation-status) · [Audio status](../../crates/spawn-audio/AGENTS.md#current-implementation-status) |
| Cooked assets and asset packaging | Offline CLI, IO virtual mounts, Assets registry and loads, and domain format producers and consumers | I03/I04, I05/I10/I12, I16/I17 | Offline cooked shaders exist. General asset cooking, loading and archives are planned. [CLI commands](../../tools/spawn-cli/src/lib.rs#L29-L36) · [ADR-0015](../adr/0015-asset-pipeline.md#decision) |
| Distributable x86-64 builds validated on Linux/Wayland and Windows/Win32 | Game/runtime composition, Platform, Render, Audio, offline cook/archive and per-target build pipeline | I16 and I17 join at I18. I19 applies for public builds. | Recorded smoke and owner sign-off cover the Linux baseline. Native Windows and Alpha distribution remain planned. [First 3D exit](../first-3d/VERIFICATION.md#exit-gate) · [Native entry point](../../src/native.rs#L18-L40) · [G4](../architecture/GATES.md#g4--release) |
| Headless simulation and future multiplayer seams | Backend-free external game with Core/Input, ECS/World and Physics. Game owns authoritative state. | I01, I05/I06, I07 | Fixed steps, input replay and mock session tests provide a baseline. External headless feature isolation, ownership and deterministic movement tests remain. [Simulation invariants](../architecture/INVARIANTS.md#simulation-time-and-determinism) · [Trust invariants](../architecture/INVARIANTS.md#multiplayer-and-trust) · [Headless finding](../architecture/ALPHA-1-FINDINGS.md#discrepancies-and-implementation-gaps) |

For I07, the local simulation owns movement state, combat outcomes and enemy decisions. Future server code can run the same simulation commands. The tick-indexed movement boundary leaves room for client prediction and reapplying pending intents after authority corrects state. Snapshot contents and the transport are for later design. Presentation reads extracted state. [Trust invariants](../architecture/INVARIANTS.md#multiplayer-and-trust) · [Proposed replication and prediction](../adr/0016-networking-and-replication.md#replication)

## Combined execution order

The waves combine development and integration prerequisites, with B00 at wave 0. The B-nodes follow the [development sequence](ALPHA-1-DEVELOPMENT-PRECEDENCE.md#recommended-development-sequence). The table is dependency-first and allows independent branches to overlap.

| Wave | Development nodes | Newly eligible integration gates |
| --- | --- | --- |
| 0 | B00 | Baseline verification exists. |
| 1 | B01–B10, B18, B24–B25, B28, B30 | Contract work starts alongside IO, diagnostics, ECS, collision and native Windows foundations. |
| 2 | B11, B12, B16–B17, B19–B23, B27, B29, B31–B32 | Implement against contracts and isolated fixtures. |
| 3 | B13, B15, B26 | I08, I09 and I11 |
| 4 | B14 | I01 and I03 |
| 5 | — | I02, I04, I10 and I12 |
| 6 | — | I05, I06, I13 and I14 |
| 7 | — | I07 |
| 8 | — | I15 |
| 9 | — | I16 and I17 |
| 10 | — | I18 |
| 11 (if public) | — | I19 |

The longest mandatory dependency chain in the combined graph has **10 nodes and 9 edges**. One example, in the diagram's dependency direction, is `I18 → I17 → I15 → I07 → I05 → I02 → B14 → B13 → B12 → B01`. The job-backed asset and scheduler branches converge with Scene/World at the external headless game. Platform, HUD and audio can prove their handoffs in parallel, and either native artifact can be blocked independently by target hardware or backend issues. Adding I19 extends the maximum by one edge if the build is public. These are path lengths in an unweighted DAG. A schedule critical path requires evidence-based durations and resource availability.

The cross-platform integration risks and open owner decisions are detailed in the [architectural findings](../architecture/ALPHA-1-FINDINGS.md). Any newly required dependency introduced by those decisions belongs in the graphs before milestone planning.
