# Peanuts Native Core Architecture

Peanuts Native is built around a modular Rust core workspace under `crates/`, a decoupled repository layout, portable `.pnk` build kits, typed `cbindgen` C99 ABI headers under `engine/include/`, and machine-enforced CI guardrails.

```text
+-----------------------------------------------------------------------------+
| 1. Android App Shell (dev.peanuts.* plain-Java modules)                     |
|    - GameActivity, Library, PackService (RustPackCutover), ConformanceActivity|
|    - PnkImporter, PnkStore, PnkCapabilitySheet, FrameGenSheet               |
+--------------------------------------+--------------------------------------+
                                       | Direct JNI (PnkNative) + Native
                                       v
+-----------------------------------------------------------------------------+
| 2. Rust Core & Build Workspace (crates/ + davdxpx/pnk-crates)               |
|    - Build:  archives, shader-split, spv-passes, rewriter, golden,          |
|              peanuts-pack, android-pack-jni, pnk, pnk-format, pnk-patchops, |
|              pnk-profile                                                    |
|    - Runtime: rt-config, rt-gpu-hal, rt-framegen, rt-companion              |
+--------------------------------------+--------------------------------------+
                                       | Deterministic C99 headers (cbindgen)
                                       v
+-----------------------------------------------------------------------------+
| 3. C Runtime Host & Vulkan Replay (engine/peanuts/, engine/host/, engine/gfx)|
|    - Thin C bridges (vka_rt_config.c, vka_hal.c, vka_shadow.c,              |
|      vka_bcn_fallback.c, lsfg_dll.c, lsfg_chain.c, peanuts_services.c)      |
+--------------------------------------+--------------------------------------+
                                       | Capabilities + quirk-isolated Vulkan
                                       v
+-----------------------------------------------------------------------------+
| 4. Target GPUs & Drivers                                                    |
|    - Adreno (Turnip / Qualcomm Stock), ARM Mali (Stock / PanVK),            |
|      Samsung Xclipse (RADV), and Vulkan 1.2 Generic Fallback                |
+-----------------------------------------------------------------------------+
```

## Architecture invariants and design rationale

Monolithic C and Python subsystems fail at scale when per-game workarounds accumulate in shared draw, texture, and build paths: a change tuned for one game slows or heats up unrelated titles, driver assumptions for one GPU break another, and large titles exceed mobile allocator budgets during asset extraction.

Peanuts Native eliminates those failure modes through six engineering invariants:

1. **Incremental Strangler-Fig migration behind C99 ABIs**: new runtime and build subsystems are authored in Rust under `crates/` and exposed through deterministic `cbindgen` headers in `engine/include/`, allowing progressive replacement without risking mass regressions.
2. **One core, zero game IDs in shared code**: per-game tuning, binary patch intent, shader tables, and anchor bindings live in portable `.pnk` build kits ([pnk-kits.md](../pnk-kits.md)) and `games/<title ID>/` profiles, never hardcoded in core draw loops.
3. **One unified shader chain**: GPU differences enter as capability-driven runtime parameters or specialization hints, never as a second parallel shader compiler.
4. **Single configuration boundary**: startup options and live UI controls flow through `PnEngineConfig`, atomic `PnLiveControls`, and Universal Epoch Gates rather than raw hot-path `getenv()` queries ([runtime-config.md](runtime-config.md)).
5. **Driver quirks behind `PnGpuBackend`**: Adreno, Qualcomm, Mali, PanVK, Xclipse, and PowerVR behavior is isolated behind `crates/rt-gpu-hal` ([gpu-hal.md](gpu-hal.md)).
6. **Zero idle cost**: inactive runtime subsystems such as companion extensions incur zero background polling threads and zero per-frame dispatch work.

## Core architecture handbook

| Chapter | Focus |
|---|---|
| [README.md](README.md) | Overview, engineering invariants, workspace crates, `cbindgen` ABIs, and CI guardrails |
| [build-engine.md](build-engine.md) | Rust build engine (`archives`, `shader-split`, `spv-passes`, `rewriter`, `golden`, `peanuts-pack`, `android-pack-jni`) and golden benchmarks |
| [runtime-config.md](runtime-config.md) | `PnEngineConfig`, atomic `PnLiveControls`, `PnConfigStrTable`, Universal Epoch Gates, and hot-path `getenv()` enforcement |
| [thermals-and-efficiency.md](thermals-and-efficiency.md) | Tile-GPU efficiency, `PN_GPU_FLOOR_BEAT=0` clock discipline, epoch thermal gates, and zero-idle power pacing |
| [gpu-hal.md](gpu-hal.md) | Multi-backend Vulkan HAL (`crates/rt-gpu-hal`), quirk flags, `ShadowBufferPool`, Rust BC1 to BC7 decoder, and Vulkan 1.2 fallback |
| [frame-generation.md](frame-generation.md) | Lossless Scaling (`crates/rt-framegen`), 1x1 dummy descriptor fallback, `lslab` memory pooling, `VkPipelineCache`, AFBC layouts, and `FrameGenSheet` |
| [companion-and-extensions.md](companion-and-extensions.md) | Modular `PnCoreHostApi` extension ABI (`crates/rt-companion`), declarative `.pnk` anchors, and static Java dispatch |
| [conformance.md](conformance.md) | Standalone `nxconformance` binary, Conformance APK (`dev.nxnative.android.conformance`), `peanuts-conformance/2` telemetry, and 8 synthetic hardware probes |

Related build-kit documentation lives in [pnk-kits.md](../pnk-kits.md).

## Repository layout

| Folder | Role |
|---|---|
| `app/` | Android application (`dev.peanuts.app`), feature packages (`dev.peanuts.build`, `dev.peanuts.ui`, `dev.peanuts.ingame`, `dev.peanuts.settings`), conformance flavor (`app/src/conformance/`), and native CLI targets (`app/host/nxconformance.c`) |
| `crates/` | Rust workspace (`archives`, `shader-split`, `spv-passes`, `rewriter`, `golden`, `android-pack-jni`, `peanuts-pack`, `rt-config`, `rt-gpu-hal`, `rt-framegen`, `rt-companion`) |
| `engine/` | C host runtime, NVN and Vulkan replay (`engine/gfx/vk_android/`), clock and service glue (`engine/peanuts/`), and `cbindgen` headers (`engine/include/`) |
| `games/` | Per-title build and runtime profiles (`games/<title ID>/`) |
| `kits/` | Build kit and mod kit manifests and release notes |
| `packer/` | Reference Python build pipeline, patch tooling, and documentation generators |
| `scripts/` | Verification, formatting, credit generation, and CI guardrail scripts |
| `tests/` | Unit, JNI, parity, documentation style, link, and guardrail test suites |
| `peanuts-docs/` | Player and developer documentation ([index](../../README.md)) |

## Rust build and runtime workspace (`crates/`)

`crates/Cargo.toml` defines an 11-crate Cargo workspace (Rust edition 2024, `rust-version = "1.85"`) plus pinned external `.pnk` crates from [davdxpx/pnk-crates](https://github.com/davdxpx/pnk-crates). Keeping host CLI binaries and Android JNI libraries on the same crates prevents format drift and Scudo heap exhaustion on mobile builds:

```text
  NSP / XCI / .nup / RomFS / UE .pak / UnityFS
                     |
                     v
  +----------------------+      bounded streaming O(1) RSS
  |   crates/archives    |--->  Yaz0, PFS0, RomFS, NUP, SARC, UE .pak, UnityFS
  +----------+-----------+
             |
             +----------------------------+----------------------------+
             v                            v                            v
  +----------------------+     +----------------------+     +----------------------+
  |  crates/shader-split |     |  crates/spv-passes   |     |    crates/rewriter   |
  |  ShaderCollector     |     |  39 SPIR-V passes    |     |  rewrite_module      |
  |  extract_bnsh/bahs/  |     |  spvn_* C ABI        |     |  apply_patch_ops     |
  +----------+-----------+     +----------+-----------+     +----------+-----------+
             |                            |                            |
             +----------------------------+----------------------------+
                                          |
                     +--------------------+--------------------+
                     v                                         v
          +----------------------+                  +----------------------+
          | crates/peanuts-pack  |                  |crates/android-pack-jni|
          | Host CLI binary      |                  | libpeanuts_pack.so   |
          +----------------------+                  +----------+-----------+
                                                               |
                                                               v
                                                    dev.peanuts.app.PackService
                                                    (RustPackCutover + CPython fallback)
```

| Crate | Responsibility |
|---|---|
| `archives` | Streaming O(1) archive readers (`Yaz0Reader`, `Pfs0Reader`, `RomFsReader`, `NupReader`, `SarcReader`, `UePakReader`, `ShaderCodeArchiveV2Reader`, `UnityFsReader`, `BoundedReader`) with OOM, preallocation, and traversal guards |
| `shader-split` | `ShaderCollector` and format extractors (`extract_bnsh`, `extract_bahs`, `extract_glslc`, `extract_mshd`, `extract_spirv_modules`, streaming UE `.pak` and `UnityFS`), emitting `shader_map.tsv`, `shader_facts.tsv`, `shader_pairs.tsv`, `pso_pairs.tsv`, and `BTCDBTCD` |
| `spv-passes` | Pure-Rust port of all 39 SPIR-V post-passes and reflection queries with `spvn_*` C ABI and `catch_unwind` FFI guards |
| `rewriter` | Parallel ARM64 NSO/NRO instruction rewriter (`rewrite_module`) and typed patch engine (`apply_patch_ops`) |
| `golden` | Deterministic byte-for-byte parity tests and release microbenchmarks comparing Rust and Python outputs |
| `peanuts-pack` | Native host CLI (`split-shaders`, `extract-archive`, `rewrite-nso`, `probe-kit`, `compile-profile`, `diff-kit`, `spv-pass`, `inspect-uepak`, `inspect-unityfs`) |
| `android-pack-jni` | Compiles `libpeanuts_pack.so`, bridging Java `PnkNative` and `RustPackBridge` to Rust |
| `rt-config` | Central `PnEngineConfig`, atomic `PnLiveControls`, `PnConfigStrTable`, and Universal Epoch Gates (`pn_engine_config.h`) |
| `rt-gpu-hal` | Multi-backend Vulkan HAL, quirk classification, memory strategy selection, and BC1 to BC7 software decoder (`pn_gpu_hal.h`) |
| `rt-framegen` | Lossless Scaling loader, safe PE32/PE32+ shader extractor, slab planner, readiness evaluator, and closed-loop frame pacer (`pn_framegen.h`) |
| `rt-companion` | Companion extension host ABI (`PN_CORE_HOST_API_VERSION_1`), `.pnk` `anchors.toml` parser, and zero-idle tick guard (`pn_core_host_api.h`) |

## `cbindgen` C99 ABI headers

Each runtime crate publishes a checked C99 header in `engine/include/` so C runtime files consume Rust types, constants, and functions from a single authoritative source:

- [engine/include/pn_engine_config.h](../../../engine/include/pn_engine_config.h): `PnEngineConfig`, `PnLiveControls`, `PnEpochGateId`, `PnEpochSubsystem`, `PnConfigStrId`, `pn_engine_config_from_env`, `pn_epoch_active`
- [engine/include/pn_gpu_hal.h](../../../engine/include/pn_gpu_hal.h): `PnGpuBackend`, `PnMemStrategy`, `PnLsfgDefaults`, `PN_QUIRK_*` flags, `pn_hal_evaluate`, `pn_bcn_*` decoder exports
- [engine/include/pn_framegen.h](../../../engine/include/pn_framegen.h): `PnPeStatus`, `PnLsfgReadiness`, `PnFgPacer`, `pn_fg_validate_pe_bytes`, `pn_fg_extract_pe_shaders`, `pn_fg_load_lossless_dll`, `pn_fg_evaluate_readiness`, `pn_fg_plan_lsfg_chain`
- [engine/include/pn_core_host_api.h](../../../engine/include/pn_core_host_api.h): `PnCoreHostApi` (`PN_CORE_HOST_API_VERSION_1`), `PnRuntimeExtension`, `PnCompanionStatus`, `pn_companion_is_active`, `pn_companion_tick_zero_idle`

## CI guardrails and automated enforcement

Architectural invariants are checked automatically on every change through `cargo test --locked`, `cargo clippy -D warnings`, NDK `clang -fsyntax-only` checks on C/ABI headers, and dedicated Python ratchets (verified at commit `31c9beddd` on 2026-12-14):

- `scripts/check_no_new_c_subsystems.py`: verifies against `scripts/c_subsystem_baseline.json` that no unapproved C or C++ source files are added under `engine/` or `app/host/` (433 baseline sources checked, 0 unexpected)
- `scripts/check_no_hotpath_env.py`: forbids raw `getenv()`, `std::env::var*`, and `VKA_ENV*` lookups inside `crates/rt-*` (outside `crates/rt-config`) and all 39 migrated C runtime files listed in `MIGRATED_C_FILES` (51 files total, 0 violations)
- `scripts/check_no_internal_reflection.py`: forbids internal `Class.forName` lookups across `dev.peanuts.*` and `dev.nxnative.*` Java sources (598 Java files scanned, 0 violations)
- `scripts/docs_style.py`: enforces UTF-8/LF line endings and typography rules across `peanuts-docs/**/*.md`

## Authorship and licensing

The modular Rust core architecture, `crates/` workspace, `.pnk` integration, GPU HAL, Lossless Scaling pipeline, central configuration ABI, and conformance suite were designed, led, and built by [davdxpx](https://github.com/davdxpx) (**Co-Lead & Chief Architect**).

All newly designed core subsystems are authored by `davdxpx`, while refactored or ported C, Python, and Java modules retain attribution to both `davdxpx` and [igawa6](https://github.com/igawa6). See [CONTRIBUTORS.md](../../project/CONTRIBUTORS.md) and [ARCHITECTURE.md](../../project/ARCHITECTURE.md).
