# Lossless Scaling v2 (`crates/rt-framegen`)

Lossless Scaling v2 replaces fragile device checks, per-frame allocations, and C pointer parsing in frame generation with `crates/rt-framegen`, exported through [engine/include/pn_framegen.h](../../engine/include/pn_framegen.h) and wired into `vka_framegen.c`, `lsfg_chain.c`, `lsfg_dll.c`, and `dev.peanuts.ui.FrameGenSheet`.

## 1x1 dummy descriptor fallback for `nullDescriptor`

Previously, `vka_framegen.c` (`device_ok()`) rejected any GPU lacking `VK_EXT_robustness2` `nullDescriptor`, blocking stock Mali and several other mobile Vulkan drivers from enabling frame generation altogether.

In Lossless Scaling v2, `nullDescriptor` is no longer a hard requirement:

- When `V.null_desc` is false (or `DM_VK_FORCE_NO_NULL_DESC=1` is active), `lsfg_chain.c` allocates a shared 1x1 zeroed dummy `VkImage` and `VkImageView` (`dummy_active`) and binds it in place of null image descriptors (`PnLsfgReadiness_ReadyDummyDescFallback`).
- On real Mali hardware lacking `nullDescriptor`, frame generation should initialize and run through this dummy descriptor path without hitting the old `device_ok()` refusal; real Mali silicon testing is still pending community verification.

## `lslab` pooling, `VkPipelineCache`, and AFBC-friendly layouts

`lsfg_chain.c` and `crates/rt-framegen` (`SlabPlanner` / `pn_fg_plan_lsfg_chain`) eliminate dynamic-resolution allocation churn and driver stalls:

- **Pooled `lslab` memory**: intermediate optical-flow and synthesis images suballocate from up to `MAX_SLABS = 16` pooled `16 MiB` slabs (`LSFG_SLAB_BYTES`), bounding RSS growth across resolution changes (`fg.chain_smoke` verifies `<= 4.0 MiB` RSS delta across 22 rebuilds).
- **Persistent `VkPipelineCache`**: `pcache_obtain` keeps a persistent Vulkan pipeline cache and counts reuse via `lsfg_chain_pcache_hits` so shader chain rebuilds avoid repeated compilation stalls.
- **AFBC-friendly layouts**: instead of leaving intermediate textures in `VK_IMAGE_LAYOUT_GENERAL` with global pipeline barriers, the chain transitions sampled optical-flow inputs to `VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL` using scoped `VkImageMemoryBarrier`s so ARM Frame Buffer Compression (AFBC) on Mali GPUs should stay intact across passes.

## Safe Rust PE32/PE32+ `Lossless.dll` loader and pacer

Instead of manual C pointer arithmetic on untrusted user-supplied DLL bytes, `crates/rt-framegen` parses PE32 and PE32+ binaries safely in Rust:

- `pn_fg_validate_pe_bytes`, `pn_fg_extract_pe_shaders`, and `pn_fg_load_lossless_dll` bounds-check every PE header, section table, and resource directory entry, returning typed `PnPeStatus` codes.
- Shader extraction pulls and renumbers the 25 performance-mode SPIR-V modules directly from `Lossless.dll`. Loading and running `Lossless.dll` on real Mali hardware should work through the dummy descriptor and AFBC-friendly chain, pending community testing on real Mali devices.
- `PnFgPacer` (`pn_fg_pacer_step`) implements a closed-loop frame pacer that adapts generated cadence to panel pacing in both fixed-multiplier and target-FPS modes.

## Redesigned Frame Generation UI (`FrameGenSheet`)

`dev.peanuts.ui.FrameGenSheet` surfaces live HAL readiness, mode selection, flow quality, and DLL status cleanly inside game and global settings:

- **Status and GPU readiness**: shows live backend/HAL readiness (including dummy descriptor fallback status) before launch
- **Frame generation**: master toggle and **Mode** selector (**Fixed multiplier** or **Target FPS**)
- **Multiplier**: **2x**, **3x**, or **4x** when using **Fixed multiplier**
- **Target frame rate**: **60**, **90**, or **120** when using **Target FPS**
- **Flow quality**: **25%**, **50%**, **75%**, or **100%** (pre-populated from `lsfg_defaults_for_backend` for the active GPU backend)
- **Lossless.dll source**: import and verification status via **Pick Lossless.dll**, closing with **Done**

## Smoke verification (`fg.chain_smoke`)

The `fg.chain_smoke` scenario in the [conformance suite](conformance-suite.md) exercises the dummy descriptor fallback, `lslab` slab pooling, and `VkPipelineCache` reuse directly on-device without requiring `Lossless.dll` or any game files. For player setup instructions, see [Settings-Performance.md](../players/Settings-Performance.md).

Lossless Scaling v2 was designed and built by [davdxpx](https://github.com/davdxpx), building on upstream frame generation work by [igawa6](https://github.com/igawa6) and lsfg-vk.
