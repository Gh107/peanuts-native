# Peanuts Native Core Architecture

The modular Rust core architecture replaces monolithic C/Python build, configuration, GPU abstraction, frame generation, and companion code with focused crates under `crates/`, a clean repository layout, and C99 ABI headers in `engine/include/` generated via `cbindgen`.

## Repository layout

The repository separates the Android app, Rust core workspace, C engine, per-game profiles, kit catalogs, Python reference tools, scripts, and test suites:

| Folder | Role |
|---|---|
| `app/` | Android application (`dev.peanuts.app`), modular feature packages (`dev.peanuts.build`, `dev.peanuts.ui`, `dev.peanuts.ingame`, `dev.peanuts.settings`), conformance flavor (`app/src/conformance/`), and native host entry points (`app/host/nxconformance.c`) |
| `crates/` | Rust workspace (`archives`, `shader-split`, `rewriter`, `golden`, `android-pack-jni`, `peanuts-pack`, `rt-config`, `rt-gpu-hal`, `rt-framegen`, `rt-companion`) |
| `engine/` | C runtime host, NVN on Vulkan (`engine/gfx/vk_android/`), clock and runtime glue (`engine/peanuts/`), and `cbindgen` ABI headers (`engine/include/`) |
| `games/` | Per-title build and runtime profiles (`games/<title ID>/`) |
| `kits/` | Build kit and mod kit manifests and release notes |
| `packer/` | Reference Python build pipeline, patch tools, and documentation generators |
| `scripts/` | Verification, formatting, and CI guardrail scripts |
| `tests/` | Test suites for Rust cutover, documentation links and style, generated headers, and guardrails |
| `peanuts-docs/` | Player and developer documentation ([index](../../README.md)) |

## Core subsystems

| Guide | Covers |
|---|---|
| [gpu-hal.md](gpu-hal.md) | Five-backend Vulkan hardware abstraction layer (`crates/rt-gpu-hal`), `ShadowBufferPool`, Rust BC1 to BC7 software decoder, and Vulkan 1.2 fallback |
| [frame-generation.md](frame-generation.md) | Lossless Scaling frame generation (`crates/rt-framegen`), 1x1 dummy descriptor fallback, `lslab` memory pooling, `VkPipelineCache`, AFBC layouts, and `FrameGenSheet` |
| [runtime-config.md](runtime-config.md) | Central atomic configuration (`crates/rt-config`), Universal Epoch Gates, GPU clock floor pacing, zero-idle companion ABI (`crates/rt-companion`), and static Java dispatch |
| [conformance.md](conformance.md) | Standalone `nxconformance` host binary, Conformance APK (`dev.nxnative.android.conformance`), and 8 synthetic hardware probes |
| [../pnk-kits.md](../pnk-kits.md) | Portable `.pnk` build kit container, typed `runtime.toml` / `patch-ops/1` schemas, 3-tier trust chains, shared `davdxpx/pnk-crates`, and Android `PnkNative` |

## Rust workspace (`crates/`)

`crates/Cargo.toml` defines a Cargo workspace (Rust edition 2024, `rust-version = "1.85"`) split into build-time and runtime crates, plus pinned external `.pnk` crates from [davdxpx/pnk-crates](https://github.com/davdxpx/pnk-crates) (`pnk`, `pnk-format`, `pnk-patchops`, `pnk-profile`, `GPL-3.0-only`):

| Crate | Responsibility |
|---|---|
| `archives` | Streaming O(1) readers (`Yaz0Reader`, `Pfs0Reader`, `RomFsReader`, `NupReader`, `SarcReader`, `BoundedReader`) |
| `shader-split` | `ShaderCollector` and extractors (`extract_bnsh`, `extract_bahs`, `extract_glslc`, `extract_mshd`, `extract_spirv_modules`), emitting `shader_map.tsv`, `shader_facts.tsv`, `shader_pairs.tsv`, `pso_pairs.tsv`, and `BTCDBTCD` |
| `rewriter` | Parallel ARM64 NSO/NRO instruction rewriter (`rewrite_module`) and typed patch engine (`apply_patch_ops`) |
| `golden` | Deterministic parity test helpers comparing Rust and Python outputs |
| `peanuts-pack` | Native host CLI (`split-shaders`, `extract-archive`, `rewrite-nso`, `probe-kit`, `compile-profile`, `diff-kit`) |
| `android-pack-jni` | Builds `libpeanuts_pack.so` (`PACK_ENGINE_VERSION = "peanuts-pack-rust/0.2.1"`), bridging Java `PnkNative` and `RustPackBridge` to Rust |
| `rt-config` | Central `PnEngineConfig`, atomic `PnLiveControls`, and Universal Epoch Gates (`pn_engine_config.h`) |
| `rt-gpu-hal` | Multi-backend Vulkan HAL, quirk detection, memory strategy selection, and BC1 to BC7 software decoder (`pn_gpu_hal.h`) |
| `rt-framegen` | Lossless Scaling frame generation loader, PE32/PE32+ shader extractor, slab planner, and closed-loop frame pacer (`pn_framegen.h`) |
| `rt-companion` | Companion extension host ABI (`PN_CORE_HOST_API_VERSION_1`) and zero-idle tick guard (`pn_core_host_api.h`) |

### Android build engine cutover

On Android, `dev.peanuts.app.PackService` routes shader splitting and binary rewriting through `RustPackCutover` (`runSplitWithRustCutover`) and `PnkNative` / `RustPackBridge`, controlled by `PN_RUST_SPLIT` and `PN_RUST_REWRITE` with automatic fallback to the CPython pipeline whenever a path cannot run natively. See [pnk-kits.md](../pnk-kits.md) for the `.pnk` container, trust model, and Android kit store (`PnkImporter`, `PnkStore`, `KitImportUi`, `PnkCapabilitySheet`).

## `cbindgen` C ABI headers

Each runtime Rust crate publishes a deterministic C99 header in `engine/include/` so existing C files consume Rust types and constants directly:

- [engine/include/pn_engine_config.h](../../../engine/include/pn_engine_config.h): `PnEngineConfig`, `PnLiveControls`, `PnEpochGateId`, `PnEpochSubsystem`, and `pn_epoch_active`
- [engine/include/pn_gpu_hal.h](../../../engine/include/pn_gpu_hal.h): `PnGpuBackend`, `PnMemStrategy`, `PnLsfgReadiness`, `PN_QUIRK_*` flags, and `pn_bcn_*` decoder exports
- [engine/include/pn_framegen.h](../../../engine/include/pn_framegen.h): `PnPeStatus`, `PnFgPacer`, `pn_fg_validate_pe_bytes`, `pn_fg_extract_pe_shaders`, `pn_fg_load_lossless_dll`, and `pn_fg_plan_lsfg_chain`
- [engine/include/pn_core_host_api.h](../../../engine/include/pn_core_host_api.h): `PnCoreHostApi` (`PN_CORE_HOST_API_VERSION_1`), `PnRuntimeExtension`, `pn_companion_is_active`, and `pn_companion_tick_zero_idle`

## CI guardrails and verification gate

CI enforces architectural invariants alongside `cargo test` and `cargo clippy`:

- `scripts/check_no_new_c_subsystems.py`: verifies against `scripts/c_subsystem_baseline.json` that no unapproved C/C++ source files or headers are added under `engine/` or `app/`
- `scripts/check_no_hotpath_env.py`: forbids raw `getenv()` calls inside render, audio, or frame-loop hot paths so settings flow through `PnEngineConfig` and `PnLiveControls`
- `scripts/check_no_internal_reflection.py`: forbids internal `Class.forName` lookups across `dev.peanuts.*` and `dev.nxnative.*` Java sources
- `scripts/docs_style.py`: enforces line-ending and typography rules on `peanuts-docs/**/*.md`

## Leadership, attribution, and licensing

The modular Rust core architecture, `crates/` workspace, `.pnk` integration, GPU HAL, Lossless Scaling pipeline, central configuration ABI, and conformance suite were designed, led, and built by [davdxpx](https://github.com/davdxpx) (**Co-Lead & Chief Architect**).

All crates under `crates/` and external [davdxpx/pnk-crates](https://github.com/davdxpx/pnk-crates) packages are licensed under `GPL-3.0-only`. Newly designed subsystems are authored by `davdxpx`, while refactored or ported C and Java runtime modules retain attribution to both `davdxpx` and `igawa6`. See [CONTRIBUTORS.md](../../project/CONTRIBUTORS.md) and [ARCHITECTURE.md](../../project/ARCHITECTURE.md).
