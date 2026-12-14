# Multi-GPU Hardware Abstraction Layer (`crates/rt-gpu-hal`)

`crates/rt-gpu-hal` isolates GPU vendor classification, Vulkan capability probing, guest memory-aliasing strategy selection, hardware quirk flags, and software block-compressed texture decoding behind [engine/include/pn_gpu_hal.h](../../../engine/include/pn_gpu_hal.h), bridged into `engine/gfx/vk_android/` through `vka_hal.c`, `vka_shadow.c`, and `vka_bcn_fallback.c`.

```text
  Switch NVN Guest Texture / Memory / Feature Request
                         |
                         v
  +-------------------------------------------------------------------+
  |  crates/rt-gpu-hal  (engine/include/pn_gpu_hal.h + vka_hal.c)     |
  |  - Evaluates PnHalProbeInput (driver_id, vendor_id, extensions)   |
  |  - Assigns PnGpuBackend + PN_QUIRK_* bitmask -> PnHalProfile      |
  +----------------+------------------------+-------------------------+
                   |                        |
       +-----------+-----------+            +-----------+-------------+
       v                       v                        v             v
  PlacedMap /            ShadowBufferPool       Native BCn       Rust BC1-BC7
  ExportedAlias          (vka_shadow.c)         Sampling         SW Decoder
  (Turnip/QCOM/PanVK)    (Mali Stock / Gen.)                     (vka_bcn_fallback.c)
```

## Design rationale

Adreno GPUs running Mesa Turnip expose desktop-like Vulkan features (`VK_EXT_map_memory_placed`, native BC1 to BC7 sampling, `VK_EXT_robustness2` `nullDescriptor`, and Vulkan 1.3 core promotion) that stock ARM Mali, PowerVR, and older proprietary drivers frequently omit. Coupling replay paths directly to those assumptions blocked non-Turnip GPUs and risked breaking Turnip fast paths whenever driver workarounds were added globally.

Isolating capability classification (`pn_hal_evaluate`) and fallback paths inside `crates/rt-gpu-hal` keeps zero-overhead fast paths intact on Turnip while allowing `MaliStock`, `MaliPanVk`, `QualcommStock`, `XclipseRadv`, and `GenericFallback` to select compatible strategies cleanly at device initialization.

## Backends and quirk matrix

`pn_hal_classify_backend` evaluates `VkDriverId` (`VK_DRIVER_ID_MESA_TURNIP = 18`, `VK_DRIVER_ID_QUALCOMM_PROPRIETARY = 8`, `VK_DRIVER_ID_ARM_PROPRIETARY = 9`, `VK_DRIVER_ID_MESA_PANVK = 20`, `VK_DRIVER_ID_MESA_RADV = 3`, `VK_DRIVER_ID_SAMSUNG_PROPRIETARY = 21`) and vendor fallbacks (`VK_VENDOR_QUALCOMM`, `VK_VENDOR_ARM`, `VK_VENDOR_AMD`, `VK_VENDOR_SAMSUNG`) into six profiles:

| Backend (`PnGpuBackend`) | Driver ID / target hardware | Default memory strategy | Key quirks & LSFG defaults |
|---|---|---|---|
| `TurnipAdreno` | `VK_DRIVER_ID_MESA_TURNIP` (18), Qualcomm Adreno | `PlacedMap` / `ExportedAlias` | None on current Turnip; LSFG default 75% flow, async compute on |
| `QualcommStock` | `VK_DRIVER_ID_QUALCOMM_PROPRIETARY` (8), Adreno stock | `ExportedAlias` / `ShadowBufferPool` | Conservative pipeline & LSFG defaults (65% flow, async compute off) |
| `MaliPanVk` | `VK_DRIVER_ID_MESA_PANVK` (20), ARM Mali on PanVK | `PlacedMap` / `ShadowBufferPool` | `PN_QUIRK_PREFER_AFBC_READONLY`, `PN_QUIRK_NO_NATIVE_BCN` (when omitted); LSFG 50% flow, async on |
| `MaliStock` | `VK_DRIVER_ID_ARM_PROPRIETARY` (9), ARM Mali proprietary | `ShadowBufferPool` | `PN_QUIRK_NO_NULL_DESCRIPTOR`, `PN_QUIRK_NO_PLACED_MEMORY`, `PN_QUIRK_NO_NATIVE_BCN`, `PN_QUIRK_PREFER_AFBC_READONLY`, `PN_QUIRK_HOST_SIGNALED_TIMELINE`; LSFG 50% flow, async off |
| `XclipseRadv` | `VK_DRIVER_ID_MESA_RADV` (3) on Samsung Xclipse | `PlacedMap` / `ExportedAlias` | Driver-probed quirk flags; LSFG 65% flow, async compute on |
| `GenericFallback` | PowerVR and unrecognized Vulkan 1.2+ GPUs | `ShadowBufferPool` | Safe conservative fallback (50% flow, async compute off) |

### Full `PN_QUIRK_*` bitmask

| Flag | Value | Runtime meaning |
|---|---|---|
| `PN_QUIRK_NO_NULL_DESCRIPTOR` | `1 << 0` | Driver omits `VK_EXT_robustness2` `nullDescriptor`; frame generation binds a 1x1 dummy `VkImageView` |
| `PN_QUIRK_SLOW_DYNAMIC_PIPELINE` | `1 << 1` | Driver has high synchronous shader compile latency; favor prewarmed `VkPipelineCache` reuse |
| `PN_QUIRK_HOST_SIGNALED_TIMELINE` | `1 << 2` | Driver benefits from host-signaled timeline semaphores (e.g., KGSL emulated timelines) |
| `PN_QUIRK_PREFER_AFBC_READONLY` | `1 << 3` | Prefer `VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL` and scoped barriers over `GENERAL` to keep AFBC/UBWC active |
| `PN_QUIRK_NO_NATIVE_BCN` | `1 << 4` | Driver omits native hardware BC1 to BC7 block-compressed textures; route via Rust BCn fallback |
| `PN_QUIRK_NO_PLACED_MEMORY` | `1 << 5` | Driver lacks `VK_EXT_map_memory_placed`; route guest memory mapping to `ExportedAlias` or `ShadowBufferPool` |
| `PN_QUIRK_SCALED_VERTEX_CVT` | `1 << 6` | Driver omits `USCALED` / `SSCALED` vertex formats; enable shader vertex conversion |
| `PN_QUIRK_PANEL_REFRESH_CAP` | `1 << 7` | Panel or driver reports a 60 Hz cap or constrained refresh window; clamp frame pacer accordingly |

`PnHalProbeInput` also exposes conformance simulation overrides (`force_shadow`, `force_bcn_fallback`, `force_no_null_desc`) so any Vulkan device can exercise non-UMA and fallback paths deterministically.

## `ShadowBufferPool` v2 non-UMA fallback (`vka_shadow.c`)

When neither `VK_EXT_map_memory_placed` (`PnMemStrategy_PlacedMap`) nor host file-descriptor aliasing (`PnMemStrategy_ExportedAlias`) is available, guest CPU memory cannot be mapped directly into fixed GPU virtual addresses.

`PnMemStrategy_ShadowBufferPool` (`vka_shadow.c` + `nvn_dirty.c`) resolves this cleanly:

- Allocates coherent host-visible staging `VkBuffer` slabs paired with device-local resources
- Replaces full-slab `memcmp` scans with `nvn_dirty` write-protect tracking, invalidates retired `dirty_span` ranges before fast-path evaluation or re-protection, and applies 256 KiB hot-chunk hysteresis so high-churn guest ranges avoid repeated fault storms (should eliminate the 116+ ms/frame CPU stalls observed on stock Mali and Samsung SPAL drivers)
- Logs periodic `ShadowBufferPool` efficiency telemetry (`fast_skips %`, `pages_copied`, `hot_chunks`) during gameplay
- Supports conformance override forcing (`DM_VK_FORCE_SHADOW=1` / `forceShadow=true`) so Snapdragon devices can verify exact non-UMA staging behavior

## True per-format BCn probing, RAM tier ceilings, and RADV startup (`vka_hal.c`, `vka_tex.c`, `vka_dev.c`)

- **Per-format BC1 to BC7 capability probing**: `pn_hal_evaluate` probes each `BC1` through `BC7` compressed format individually into `bcn_native_mask` rather than gating everything behind coarse `textureCompressionBC`. Proprietary drivers with partial hardware BCn support (such as Samsung Xclipse SPAL exposing `BC1` to `BC3` at `mask=0x07`) should use hardware sampling for supported formats and invoke the Rust BCn decoder only for missing formats.
- **Low-memory startup & image cache ceiling (`vka_texlimit.h`, `vka_tex.c`)**: startup staging and pool budgets scale down safely when `MemAvailable` is tight, and the Adaptive-HAL image cache ceiling drives `vka_tex` eviction (`LowMem` 512 MiB, `MidRange` 768 MiB normal / 512 MiB under pressure, `HighEnd` uncapped normal / 1024 MiB under pressure) while protecting the active 8-frame `ws_bytes` working set and honoring manual `DM_VK_IMG_LIMIT_MB`.
- **Mesa RADV startup timeline probe**: `vka_dev.c` skips the blocking 2-second host-event timeline probe on Mesa RADV (`XclipseRadv`), avoiding the boot delay and false timeout reports on Xclipse RADV.

## Rust BC1 to BC7 software texture decoder (`bcn.rs`)

Mobile GPUs on stock Mali and some PowerVR drivers expose ASTC/ETC2 but cannot sample Switch BC1 through BC7 textures natively in hardware. `crates/rt-gpu-hal/src/bcn.rs` implements a deterministic software decoder (`decode_bc1_block` through `decode_bc7_block`) compiled into the engine through `engine/gfx/vk_android/vka_bcn_fallback.c`:

- **`pn_bcn_is_nvn_format`**: checks whether an NVN texture format maps to a supported BC1 to BC7 compressed block layout
- **`pn_bcn_format_info`**: populates `PnBcnFormatInfo` (`target_format`, `bytes_per_pixel`, `block_bytes`, `is_srgb`) with uncompressed Vulkan target format (`PnBcnTargetFormat`: `Rgba8Unorm`, `Rgba8Srgb`, `R8Unorm`, `R8Snorm`, `Rg8Unorm`, `Rg8Snorm`, `Rgba16Sfloat`)
- **`pn_bcn_decode_surface`**: decodes 2D surfaces and mip levels into uncompressed texel buffers prior to Vulkan staging, validated pixel-exact (`max_diff = 0/255` on BC1) in the `tex.rgba_bcn` conformance scenario

## Vulkan 1.2 device fallback (`vka_dev.c`)

Older SoC BSPs often report Vulkan API `1.2.x` in the loader while still exposing promoted KHR/EXT extensions needed by the replay backend. `engine/gfx/vk_android/vka_dev.c` accepts Vulkan `1.2` devices alongside `VK_API_1_3` when the required promoted extensions (`VK_KHR_dynamic_rendering`, `VK_KHR_synchronization2`, `VK_KHR_timeline_semaphore`, `VK_EXT_extended_dynamic_state`, and related device features) are advertised.

## Verification status on Mali and Xclipse

The HAL classification logic, `ShadowBufferPool` v2, per-format BCn capability probing, Adaptive-HAL image cache ceiling, live thermal/RAM LSFG pacing, Rust BCn software decoder, Vulkan 1.2 fallback, and dummy-descriptor path were verified in both Standard and Simulated Mali mode (`forceShadow=true`, `forceBcnFallback=true`, `forceNoNullDesc=true`) via [conformance.md](conformance.md) on an AYN Thor (Android 13) at commit `b1a76da6d0a9` (`core-0.1.2`), passing **9/9 scenarios** (`QualcommStock` 9/9 PASS at `334.34 FPS`, `Simulated Mali` 9/9 PASS at `333.33 FPS`, `max_diff=0/255` on software BC1 decode).

Real ARM Mali (`MaliStock`, `MaliPanVk`) and Samsung Xclipse (`940` SPAL and Mesa RADV) hardware should benefit from `ShadowBufferPool` v2, partial hardware BC1 to BC3 support, and memory-tier cache limits, pending community device verification through `core-0.1.2` `conformance-report.json` and playtest logs. See [gpu-drivers.md](../../players/faq/gpu-drivers.md) and [rendering.md](../../reference/rendering.md) for driver diagnostics.

The Multi-GPU HAL and Mali groundwork were designed and built by [davdxpx](https://github.com/davdxpx), building on upstream Vulkan runtime work by [igawa6](https://github.com/igawa6).
