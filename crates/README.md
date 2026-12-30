# The Rust workspace (`crates/`)

Every Rust crate of Peanuts Native: the runtime core the host links, the build engine the app and the packer run, and the
tools that generate and check them. Each crate has its own README with what it is for, its C header, the C or Python it
takes the place of and how to test it. The `.pnk` kit crates (`pnk`, `pnk-format`, `pnk-patchops`, `pnk-profile`) are not
here: they come from [pnk-crates](https://github.com/davdxpx/pnk-crates) at a pinned commit, vendored in
`third_party/rust-vendor/` like every other dependency ([core/README.md](../peanuts-docs/development/core/README.md)).

The folders are flat (`crates/<name>`), the usual form of a Cargo workspace. What keeps them apart is the layer each crate
belongs to, which [`scripts/check_crate_layers.py`](../scripts/check_crate_layers.py) checks: dependencies point one way, and
a crate without a layer fails ([Crate layers](../peanuts-docs/development/core/README.md#crate-layers)).

## Crates by layer

| Layer | Crate | What it is |
|---|---|---|
| base | [rt-config](rt-config/README.md) | The configuration: values read once at start, switches that change while a game runs, default gates by epoch |
| base | [rt-gpu-hal](rt-gpu-hal/README.md) | The GPU and its driver: backend, facts, quirks, every driver-dependent default, CPU BCn decoding, driver guards |
| base | [rt-ir](rt-ir/README.md) | A read-only view over the NVN command records, and the layouts of the NVN objects |
| base | [arm32-core](arm32-core/README.md) | What Prepare and the runtime of 32-bit games both need, defined once |
| runtime | [rt-memory](rt-memory/README.md) | Guest memory, image and view lifetime, the texture cache's limit and eviction, the memory strategy |
| runtime | [rt-rendergraph](rt-rendergraph/README.md) | Pass planning and pass-end barriers for the Vulkan replay |
| runtime | [rt-pso](rt-pso/README.md) | The SPIR-V rewrites the replay makes when it creates a shader module |
| runtime | [rt-texture](rt-texture/README.md) | The format plan per NVN format, the parallel upload's plan, and how a texture lies in the game's memory |
| runtime | [rt-scheduler](rt-scheduler/README.md) | Thread and clock decisions: audio update and catch-up, buffer depth, concealment, the stall watchdog, present pacing on the panel's grid, the GPU clock floor |
| runtime | [rt-framegen](rt-framegen/README.md) | Frame generation's readiness, image slab, pacer and the bounded `Lossless.dll` reader |
| runtime | [rt-companion](rt-companion/README.md) | The host API an extension gets, the extension registry and the `anchors.toml` parser |
| runtime | [rt-horizon](rt-horizon/README.md) | What Horizon does for a game, its services and the rules of its processes, as it leaves `engine/host` |
| runtime | [rt-multiplayer](rt-multiplayer/README.md) | Peanuts Multiplayer runtime logic (`shared/`, `online/` incl. account/friends/force/trust/presence/jni, `local/` incl. auth/disc/ldn/mpnet/room; `engine/include/pn_multiplayer.h`) |
| backend | [rt-vk-backend](rt-vk-backend/README.md) | The Vulkan output of the replay as it leaves C: today the NVN state, the pipeline key, the vertex input, the dynamic state, the vertex and index buffers, the draw path's diagnostics and the ring of host-signalled timeline values |
| backend | [rt-nvn](rt-nvn/README.md) | The NVN front end as it leaves C: today the programs' keys and copies, the device's answers, the descriptor pools' ranges, the shader-code pools, command memory and the textures a flush publishes |
| link | [rt-host](rt-host/README.md) | `librt_host.a`, the one static library a host binary links |
| build | [archives](archives/README.md) | Streaming readers of the Switch's containers and compressions |
| build | [shader-split](shader-split/README.md) | Finds, deduplicates and packages a game's shaders |
| build | [spv-passes](spv-passes/README.md) | The SPIR-V post-passes of the shader step |
| build | [rewriter](rewriter/README.md) | Rewrites a game's ARM64 modules to run natively |
| build | [android-pack-jni](android-pack-jni/README.md) | `libpeanuts_pack.so`, the app's JNI library: kits, rewriting, shaders, containers |
| build | [peanuts-pack](peanuts-pack/README.md) | The build engine's command line on a computer |
| build | [golden](golden/README.md) | Byte-for-byte parity of each Rust build step with the Python tool it replaces |
| build | [arm32-xlate](arm32-xlate/README.md) | Prepare's AArch32 to AArch64 translator for 32-bit games |
| tool | [nvn-ir-gen](nvn-ir-gen/README.md) | Writes the command records' C header and Rust types from their schema |
| tool | [conformance](conformance/README.md) | The judge and combiner of conformance reports |
| testhost | [desktop-host](desktop-host/README.md) | The replay's conformance run on an x86_64 Linux desktop (lavapipe), correctness only |

## Which crate owns a piece of code

A part that leaves C goes straight to the crate that keeps it. The callers and the topic decide, not the file's name. Take the
first line that fits:

1. The NVN front end and the Vulkan side both need it: a runtime crate, by topic. `rt-nvn` and `rt-vk-backend` never depend on
   each other. Example: block-linear texture copies are in `rt-texture`, because the game's own texel reads and the upload use them.
2. It describes only the game's NVN objects or commands: `rt-nvn`.
3. It is a fact about a driver or a GPU (what it can do, what is broken, a default value): `rt-gpu-hal`. How a frame runs, its pace
   and Vulkan's own mechanics do not go there.
4. It decides about images, their formats, sizes and contents: `rt-texture`. About shaders, their rewrites and pipelines: `rt-pso`.
   About passes, their order, barriers and what a draw does to a target: `rt-rendergraph`. About guest memory: `rt-memory`.
5. It is Vulkan's mechanics (commands, semaphores, objects): `rt-vk-backend`.
6. It is about when something runs (present pace, threads, the GPU's clock): `rt-scheduler`.
7. It is what a service of Horizon answers, or a rule for the game's process (files, handles, the audio renderer): `rt-horizon`.
   Guest memory itself stays in `rt-memory`.

If two of them fit, split the part. If none fits, ask in the pull request before moving it. An exported function that lost its last
C caller goes with the move.

## One static library

Only [rt-host](rt-host/README.md) is a static library. The runtime and backend crates are rlibs, and rt-host puts them, with one copy of
`std` and of each crate they share, into `librt_host.a`, which `libnxhost.so`, `nxreplay` and the C host tests link. The C
side reaches each crate through its header in `engine/include/`, written by cbindgen from the crate's `cbindgen.toml`; a
test in the crate checks the header is what cbindgen makes. `android-pack-jni` and `spv-passes` are shared libraries of
their own, loaded by the app and the packer.

## Rules the checks keep

- No game data, keys, dumps or compiled shaders in a crate, a test or a fixture.
- No environment read on a hot path: only `rt-config` reads the environment, at start
  (`scripts/check_no_hotpath_env.py`).
- A decision that depends on the GPU driver lives in `rt-gpu-hal`, never in a C branch (`scripts/check_driver_branches.py`).
- No new C file under `engine/` (`scripts/check_no_new_c_subsystems.py`), and no C file grows: new logic goes into a crate
  and the C side calls it.
- No title IDs or shader keys in engine code (`scripts/check_game_ids.py`, `scripts/check_shader_keys.py`).
- A part moves to Rust in steps: a shadow beside the C decision, equal results on devices, the switch, then the C code goes.

## Building and checking

From the repository root:

```sh
python3 scripts/rust_core_gate.py --offline
cargo test --manifest-path crates/Cargo.toml --workspace --locked
cargo clippy --manifest-path crates/Cargo.toml --workspace --all-targets -- -D warnings
python3 scripts/check_crate_layers.py
```

The gate runs formatting, clippy, every test of the workspace, the layer and header checks and the C guards above. On
Windows, set `PYTHONUTF8=1` and put a JDK 17 first in `PATH` for the JVM tests it starts. A header changes only through
cbindgen: `cbindgen --config crates/<crate>/cbindgen.toml --crate <crate> --output engine/include/<header>`.

## Licence

The crates are GPL-3.0-only. A file written here starts with `// SPDX-License-Identifier: GPL-3.0-only` and
`// Copyright (C) 2026 davdxpx`; a file that ports igawa6's code says so in one more line
(`scripts/check_copyright_headers.py` checks the copyright lines).

## Credits

Designed and built by @davdxpx.
