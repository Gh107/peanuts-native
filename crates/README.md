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
| base | [rt-ir](rt-ir/README.md) | A read-only view over the NVN command records |
| runtime | [rt-memory](rt-memory/README.md) | Guest memory, image and view lifetime, the texture cache's limit and eviction, the memory strategy |
| runtime | [rt-rendergraph](rt-rendergraph/README.md) | Pass planning and pass-end barriers for the Vulkan replay |
| runtime | [rt-pso](rt-pso/README.md) | The SPIR-V rewrites the replay makes when it creates a shader module |
| runtime | [rt-texture](rt-texture/README.md) | The format plan per NVN format and the parallel upload's plan |
| runtime | [rt-scheduler](rt-scheduler/README.md) | Thread and clock decisions: audio update and catch-up, buffer depth, concealment, the stall watchdog |
| runtime | [rt-framegen](rt-framegen/README.md) | Frame generation's readiness, image slab, pacer and the bounded `Lossless.dll` reader |
| runtime | [rt-companion](rt-companion/README.md) | The host API an extension gets, the extension registry and the `anchors.toml` parser |
| link | [rt-host](rt-host/README.md) | `librt_host.a`, the one static library a host binary links |
| build | [archives](archives/README.md) | Streaming readers of the Switch's containers and compressions |
| build | [shader-split](shader-split/README.md) | Finds, deduplicates and packages a game's shaders |
| build | [spv-passes](spv-passes/README.md) | The SPIR-V post-passes of the shader step |
| build | [rewriter](rewriter/README.md) | Rewrites a game's ARM64 modules to run natively |
| build | [android-pack-jni](android-pack-jni/README.md) | `libpeanuts_pack.so`, the app's JNI library: kits, rewriting, shaders, containers |
| build | [peanuts-pack](peanuts-pack/README.md) | The build engine's command line on a computer |
| build | [golden](golden/README.md) | Byte-for-byte parity of each Rust build step with the Python tool it replaces |
| tool | [nvn-ir-gen](nvn-ir-gen/README.md) | Writes the command records' C header and Rust types from their schema |
| tool | [conformance](conformance/README.md) | The judge and combiner of conformance reports |

The layer `backend` (`rt-vk-backend`, `rt-nvn`) is in the script's table for the Vulkan output and the NVN front end; no
crate of it exists yet.

## One static library

Only [rt-host](rt-host/README.md) is a static library. The runtime crates are rlibs, and rt-host puts them, with one copy of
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

## Licence and file headers

The crates are GPL-3.0-only. A file written for this workspace starts with:

```
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
```

A file that ports code from upstream Peanuts Native adds a line naming where it comes from, for example
`// Based on igawa6's original C implementation (vka_spv_precise_depth in vka_spvpatch.c).`, and keeps any third-party
notice the original had (Eden, lsfg-vk). `scripts/check_copyright_headers.py` checks the copyright lines.

## Credits

The Rust foundation (the workspace, its layers, the C boundary through cbindgen, one static library, and most of the
crates) was designed and built by davdxpx, one crate and one C header at a time. virizar wrote the `conformance` crate,
and g0giberry started `rt-rendergraph` with its graph and pass-end barrier tracker; Shape6253 added the BCn stride checks,
the geometry viewport pass and its parity tests. Much of what the crates replace came with Banana Native (by moceure,
built on seedds' nxnative) and was carried and extended in Peanuts Native by igawa6; each crate's README says which parts
are based on whose work.
