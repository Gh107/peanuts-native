# Core v2 architecture

Core v2 is a Strangler-Fig migration of Peanuts Native's build engine, runtime configuration, GPU abstraction, frame generation, and companion ABI into a Rust workspace (`crates/`), alongside a clean B-layout repository structure and portable `.pnk` build kits.

New subsystems are built in Rust and exposed to the C engine and Android JNI through generated `cbindgen` headers under `engine/include/`, while existing C subsystems stay frozen against new subsystem growth.

## Repository B-layout

The repository separates the Android app, Rust core workspace, C engine, per-game profiles, kit catalogs, Python tooling, scripts, and tests:

| Folder | Role |
|---|---|
| `app/` | Android app (`dev.peanuts.app`), feature packages (`dev.peanuts.build`, `dev.peanuts.ui`, etc.), conformance flavor (`app/src/conformance/`), and native host entry points (`app/host/nxconformance.c`) |
| `crates/` | Core v2 Rust workspace (`archives`, `shader-split`, `rewriter`, `golden`, `android-pack-jni`, `peanuts-pack`, `rt-config`, `rt-gpu-hal`, `rt-framegen`, `rt-companion`) |
| `engine/` | C host, NVN on Vulkan (`engine/gfx/vk_android/`), clock and runtime glue (`engine/peanuts/`), and `cbindgen` headers (`engine/include/`) |
| `games/` | Per-title build and runtime profiles (`games/<title ID>/`) |
| `kits/` | Build kit and mod kit manifests and release notes |
| `packer/` | Legacy/reference Python build pipeline, patch tools, and doc generators |
| `scripts/` | Developer, verification, and CI guardrail scripts |
| `tests/` | Repository test suites for Rust cutover, docs style, headers, and guardrails |
| `peanuts-docs/` | Player and developer documentation ([index](../README.md)) |

## Rust workspace (`crates/`)

`crates/Cargo.toml` defines a Cargo workspace (Rust edition 2024, `rust-version = "1.85"`) split into build-time and runtime crates, plus pinned external `.pnk` crates from `davdxpx/pnk-crates` (`pnk`, `pnk-format`, `pnk-patchops`, `pnk-profile`, `GPL-3.0-only`):

| Crate | Responsibility |
|---|---|
| `archives` | Streaming O(1) readers for `Yaz0Reader`, `Pfs0Reader`, `RomFsReader`, `NupReader`, `SarcReader`, and `BoundedReader` |
| `shader-split` | `ShaderCollector` and format extractors (`extract_bnsh`, `extract_bahs`, `extract_glslc`, `extract_mshd`, `extract_spirv_modules`), emitting `shader_map.tsv`, `shader_facts.tsv`, `shader_pairs.tsv`, `pso_pairs.tsv`, and `BTCDBTCD` |
| `rewriter` | Parallel ARM64 NSO/NRO instruction rewriter (`rewrite_module`) and typed patch-op engine (`apply_patch_ops`) |
| `golden` | Deterministic golden-output verification helpers for the build engine |
| `peanuts-pack` | Native host CLI (`split-shaders`, `extract-archive`, `rewrite-nso`, `probe-kit`, `compile-profile`, `diff-kit`) |
| `android-pack-jni` | Builds `libpeanuts_pack.so` (`PACK_ENGINE_VERSION = "peanuts-pack-rust/0.2.1"`), bridging Java `PnkNative` and `RustPackBridge` to Rust |
| `rt-config` | Central `PnEngineConfig`, atomic `PnLiveControls`, and Universal Epoch Gates (`pn_engine_config.h`) |
| `rt-gpu-hal` | Five-backend Vulkan HAL, quirk detection, memory strategy, and BC1 to BC7 software decoder (`pn_gpu_hal.h`) |
| `rt-framegen` | Lossless Scaling v2 loader, PE32/PE32+ shader extractor, slab planner, and frame pacer (`pn_framegen.h`) |
| `rt-companion` | Companion extension host ABI v1 and zero-idle-cost tick guard (`pn_core_host_api.h`) |

### Android build engine cutover

On Android, `dev.peanuts.app.PackService` routes shader splitting and binary rewriting through `RustPackCutover` (`runSplitWithRustCutover`) and `PnkNative` / `RustPackBridge`, controlled by `PN_RUST_SPLIT` and `PN_RUST_REWRITE` with automatic fallback to the CPython pipeline if a step cannot run natively. See [pnk-kits.md](pnk-kits.md) for the `.pnk` container, trust model, and Android kit store (`PnkImporter`, `PnkStore`, `KitImportUi`, `PnkCapabilitySheet`).

## `cbindgen` C ABI headers

Each runtime Rust crate publishes a deterministic C99 header in `engine/include/` so C runtime files consume Rust types without duplicating structs or constants:

- [engine/include/pn_engine_config.h](../../engine/include/pn_engine_config.h): `PnEngineConfig`, `PnLiveControls`, `PnEpochGateId`, `PnEpochSubsystem`, and `pn_epoch_active`
- [engine/include/pn_gpu_hal.h](../../engine/include/pn_gpu_hal.h): `PnGpuBackend`, `PnMemStrategy`, `PnLsfgReadiness`, `PN_QUIRK_*` flags, and `pn_bcn_*` decoder exports
- [engine/include/pn_framegen.h](../../engine/include/pn_framegen.h): `PnPeStatus`, `PnFgPacer`, `pn_fg_validate_pe_bytes`, `pn_fg_extract_pe_shaders`, `pn_fg_load_lossless_dll`, and `pn_fg_plan_lsfg_chain`
- [engine/include/pn_core_host_api.h](../../engine/include/pn_core_host_api.h): `PnCoreHostApi` (`PN_CORE_HOST_API_VERSION_1`), `PnRuntimeExtension`, `pn_companion_is_active`, and `pn_companion_tick_zero_idle`

## CI guardrails and verification gate

`scripts/core_v2_gate.py` (run in `.github/workflows/core-v2.yml`) enforces Core v2 invariants alongside `cargo test` and `cargo clippy`:

- `scripts/check_no_new_c_subsystems.py`: verifies against `scripts/c_subsystem_baseline.json` that no new C/C++ subsystems or unapproved headers are added under `engine/` or `app/`
- `scripts/check_no_hotpath_env.py`: forbids raw `getenv()` calls inside render, audio, or frame-loop hot paths; new settings must flow through `PnEngineConfig` / `PnLiveControls`
- `scripts/check_no_internal_reflection.py`: forbids internal `Class.forName` lookups across `dev.peanuts.*` and `dev.nxnative.*` Java sources (94 call sites across 40 files were removed)
- `scripts/docs_style.py`: enforces line-ending and typography rules on `peanuts-docs/**/*.md`

## Core v2 feature guides

- [pnk-kits.md](pnk-kits.md): Portable `.pnk` v1 build kits, `pnk-cert/1` trust chains, and Android import UI
- [multi-gpu-hal.md](multi-gpu-hal.md): Five-backend Vulkan HAL, `ShadowBufferPool`, BC1 to BC7 software decoder, and Vulkan 1.2 fallback
- [lsfg-v2.md](lsfg-v2.md): Lossless Scaling v2, 1x1 dummy descriptor fallback, `lslab` pooling, AFBC layouts, and Frame Generation sheet
- [conformance-suite.md](conformance-suite.md): Standalone `nxconformance` host binary, Conformance APK, and 8 synthetic hardware probes
- [thermals-and-epochs.md](thermals-and-epochs.md): `PnEngineConfig`, Universal Epoch Gates, `PN_GPU_FLOOR_BEAT`, and zero-idle companion ABI

## Licensing and attribution

The `crates/` workspace and shared `pnk-crates` packages are licensed under `GPL-3.0-only`. Newly designed Core v2 subsystems are authored by `davdxpx`; refactored or ported C/Java runtime modules retain attribution to both `davdxpx` and `igawa6`. See [CONTRIBUTORS.md](../project/CONTRIBUTORS.md) and [ARCHITECTURE.md](../project/ARCHITECTURE.md).

Core v2 architecture was designed and built by [davdxpx](https://github.com/davdxpx), building on Peanuts Native by [igawa6](https://github.com/igawa6).
