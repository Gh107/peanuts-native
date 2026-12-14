# Lossless Scaling Frame Generation (`crates/rt-framegen`)

Lossless Scaling frame generation integrates `crates/rt-framegen` via [engine/include/pn_framegen.h](../../../engine/include/pn_framegen.h), bridging into `engine/gfx/vk_android/vka_framegen.c`, `lsfg/lsfg_dll.c`, `lsfg/lsfg_chain.c`, `lsfg/lsfg_pacer.c`, and the Android UI controller `dev.peanuts.ui.FrameGenSheet`.

```text
  User Lossless.dll bytes
             |
             v
  +-------------------------------------------------------------------+
  | crates/rt-framegen PE32/PE32+ Validator & SPIR-V Extractor        |
  | (pn_fg_validate_pe_bytes / pn_fg_extract_pe_shaders)              |
  | Bounds-checks PE headers, sections, resources -> 25 SPIR-V modules|
  +---------------------------------+---------------------------------+
                                    |
                                    v
  +-------------------------------------------------------------------+
  | SlabPlanner & lsfg_chain.c                                        |
  | - MAX_SLABS = 16 x 16 MiB lslab pool (bounded RSS on res change)  |
  | - Persistent VkPipelineCache (lsfg_chain_pcache_hits)             |
  | - SHADER_READ_ONLY_OPTIMAL transitions + scoped barriers (AFBC)   |
  | - Shared 1x1 dummy VkImageView when nullDescriptor is absent      |
  +---------------------------------+---------------------------------+
                                    |
                                    v
  +-------------------------------------------------------------------+
  | PnFgPacer (pn_fg_pacer_step)                                      |
  | Closed-loop cadence control (Fixed multiplier or Target FPS)      |
  +-------------------------------------------------------------------+
```

## Design rationale

Earlier mobile frame generation hit five structural bottlenecks: drivers lacking `VK_EXT_robustness2` `nullDescriptor` (such as stock ARM Mali drivers) were rejected unconditionally in `vka_framegen.c`, dynamic resolution switches repeatedly freed and reallocated large optical-flow buffers, rebuilds suffered pipeline compilation hitches, `VK_IMAGE_LAYOUT_GENERAL` with global barriers disabled ARM Frame Buffer Compression (AFBC), and PE shader extraction relied on manual C pointer arithmetic over user-provided DLL files.

Moving PE parsing, slab planning (`pn_fg_plan_lsfg_chain`), readiness classification (`pn_fg_evaluate_readiness`), and frame pacing (`pn_fg_pacer_step`) into `crates/rt-framegen` fixes all five issues simultaneously while preserving a clean C99 boundary for the Vulkan command recorder.

## 1x1 dummy descriptor fallback for `nullDescriptor`

When `VK_EXT_robustness2` `nullDescriptor` is absent or `DM_VK_FORCE_NO_NULL_DESC=1` (`pn_rt_config_force_no_null_desc_env`) is set, `vka_framegen.c` no longer rejects the GPU:

- `pn_fg_evaluate_readiness` reports `PnLsfgReadiness_ReadyDummyDescFallback` with `uses_dummy_descriptor = true` and `can_run = true`, aligned with `PN_QUIRK_NO_NULL_DESCRIPTOR` from `crates/rt-gpu-hal`.
- `lsfg_chain.c` allocates one shared 1x1 zeroed `VkImage` and `VkImageView` (`dummy_active`) and binds it wherever Lossless Scaling descriptors previously expected a null image descriptor.
- On real Mali hardware lacking `nullDescriptor`, frame generation should initialize and run cleanly through this path without hitting legacy driver refusal; real Mali silicon testing is still pending community verification.

## `lslab` memory pooling, `VkPipelineCache`, and AFBC-friendly layouts

Three graphics optimizations keep frame generation stable and bandwidth-efficient across dynamic-resolution titles:

- **Pooled `lslab` allocations (`pn_fg_plan_lsfg_chain`)**: optical-flow, motion-vector (`PnSlabFormatClass`: `Rgba8`, `FlowR8`, `MotionRgba16f`), and synthesis intermediates suballocate from up to `MAX_SLABS = 16` pooled `16 MiB` device slabs (`LSFG_SLAB_BYTES`). During dynamic resolution changes, `PnSlabPlanSummary` tracks lifetime aliasing so allocations reuse pooled slabs rather than churning driver heaps (`fg.chain_smoke` enforces `<= 4.0 MiB` RSS delta across 22 rebuilds).
- **Persistent `VkPipelineCache`**: `pcache_obtain` keeps a persistent pipeline cache alive across chain rebuilds and records hits (`lsfg_chain_pcache_hits`) to eliminate shader recompilation stalls.
- **AFBC-friendly shader-read transitions**: `lsfg_chain_prepare_input` transitions sampled inputs to `VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL` using scoped `VkImageMemoryBarrier`s instead of keeping textures in `VK_IMAGE_LAYOUT_GENERAL` with full-pipeline stalls, so tile-GPU compression (AFBC on Mali, UBWC on Adreno) should remain intact across passes.

## Safe Rust PE32/PE32+ `Lossless.dll` loader and closed-loop pacer

- **Bounds-checked PE parsing**: `pn_fg_validate_pe_bytes`, `pn_fg_extract_pe_shaders`, `pn_fg_validate_lossless_dll`, `pn_fg_load_lossless_dll`, and `pn_fg_free_lossless_modules` validate DOS/COFF headers, section bounds, and resource directories in safe Rust, returning typed `PnPeStatus` codes (`Ok`, `NotInstalled`, `Unreadable`, `NotPe`, `MissingShaders`, `TranslationFailed`) before extracting `PN_LSFG_NMODULES` (`25`) performance-mode SPIR-V modules into `PnLsfgShaderArchive`.
- **Mali `Lossless.dll` expectation**: loading and executing `Lossless.dll` on real ARM Mali devices should work via the dummy descriptor fallback and AFBC-friendly barrier chain, pending community device reports.
- **Live thermal and memory-pressure adaptive loop (`vka_perf.c`, `vka_hal.c`, `vka_framegen.c`)**: a 5-second gameplay tick feeds live thermal severity and available-memory pressure into `pn_hal_adapt_step`, dynamically scaling optical-flow quality (`65 -> 55 -> 42`) and cleanly pausing frame generation under Critical pressure without tearing down the LSFG swapchain.
- **Closed-loop cadence (`PnFgPacer`)**: `pn_fg_pacer_step` takes `PnFgPaceInput` (`capacity`, `multiplier`, `target_rate`, `period_s`, `refresh_ns`, `now_s`, `acq_s`, `game_wait_s`) and emits `PnFgPaceOutput` (`warm`, `ng`, `capped`, `throttled`, `interval_s`, `hold_s`), adapting generated cadence to active panel refresh limits without runaway pacing drift (`PN_LSFG_MAX_GENERATIONS = 3`).

## Redesigned Frame Generation UI (`FrameGenSheet`)

`dev.peanuts.ui.FrameGenSheet` presents HAL readiness, mode selection, flow quality, and DLL state inside unified `Sheet` / `PUi` cards driven by backend-aware defaults (`pn_hal_lsfg_defaults`):

- **Status and GPU readiness**: shows live backend readiness (`Ready` vs dummy descriptor fallback or missing capability)
- **Frame generation**: master toggle and **Mode** selector (**Fixed multiplier** or **Target FPS**)
- **Multiplier**: **2x**, **3x**, or **4x** (defaults active for fixed-multiplier mode)
- **Target frame rate**: **60**, **90**, or **120** (for target-FPS mode)
- **Flow quality**: **25%**, **50%**, **75%**, or **100%** (pre-selected by HAL backend: `50%` Mali/Generic, `65%` Qualcomm Stock/Xclipse RADV, `75%` Turnip)
- **Lossless.dll source**: import and verification status with **Pick Lossless.dll**, closing via **Done**

## Automated smoke probe (`fg.chain_smoke`)

The `fg.chain_smoke` scenario in [conformance.md](conformance.md) validates the 1x1 dummy descriptor fallback, `lslab` suballocation, and `VkPipelineCache` reuse across 22 resolution rebuilds on-device without requiring `Lossless.dll` or any game dump. On an AYN Thor (Android 13, `core-0.1.2`, commit `b1a76da6d0a9`), Simulated Mali passed `fg.chain_smoke` (`22/22` pipeline cache hits, `0.00 MiB` RSS delta) inside a full **9/9 PASS** conformance run (`333.33 FPS`). Live thermal/RAM adaptive scaling should match on Mali and Xclipse hardware, pending device playtests. For player setup steps, see [Settings-Performance.md](../../players/Settings-Performance.md).

Lossless Scaling frame generation was designed and built by [davdxpx](https://github.com/davdxpx), building on upstream frame generation work by [igawa6](https://github.com/igawa6) and lsfg-vk.
