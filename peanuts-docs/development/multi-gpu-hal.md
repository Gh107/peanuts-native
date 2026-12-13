# Multi-GPU HAL and Mali groundwork

`crates/rt-gpu-hal` moves GPU vendor detection, memory-strategy selection, hardware quirk flags, and fallback texture decoding out of scattered Vulkan driver checks into a single typed layer exported via [engine/include/pn_gpu_hal.h](../../engine/include/pn_gpu_hal.h) and bridged in `engine/gfx/vk_android/` (`vka_hal.c`, `vka_shadow.c`, `vka_bcn_fallback.c`).

## Five backends and quirk matrix

`PnGpuBackend` classifies the active Vulkan device into five GPU/driver profiles plus `GenericFallback`:

| Backend (`PnGpuBackend`) | Target hardware / driver | Default memory strategy | Key quirks handled |
|---|---|---|---|
| `TurnipAdreno` | Qualcomm Adreno on Mesa Turnip | `PlacedMap` / `ExportedAlias` | None on modern Turnip; highest LSFG defaults (75%, async compute on) |
| `QualcommStock` | Qualcomm Adreno proprietary driver | `ExportedAlias` / `ShadowBufferPool` | Conservative pipeline and LSFG defaults (65%, async compute off) |
| `MaliPanVk` | ARM Mali on Mesa PanVK | `PlacedMap` / `ShadowBufferPool` | `PN_QUIRK_PREFER_AFBC_READONLY`, `PN_QUIRK_NO_NATIVE_BCN` (where omitted), LSFG defaults 50% async on |
| `MaliStock` | ARM Mali proprietary driver | `ShadowBufferPool` | `PN_QUIRK_NO_NULL_DESCRIPTOR`, `PN_QUIRK_NO_PLACED_MEMORY`, `PN_QUIRK_NO_NATIVE_BCN`, `PN_QUIRK_PREFER_AFBC_READONLY`, `PN_QUIRK_HOST_SIGNALED_TIMELINE`, LSFG defaults 50% async off |
| `XclipseRadv` | Samsung Xclipse (AMD RDNA) on RADV | `PlacedMap` / `ExportedAlias` | Hardware-aligned quirk probe; LSFG defaults 65% async on |
| `GenericFallback` | PowerVR and unrecognized Vulkan 1.2+ GPUs | `ShadowBufferPool` | Safe fallback defaults: 50% flow quality, async compute off |

The full `PN_QUIRK_*` bitmask tracks `PN_QUIRK_NO_NULL_DESCRIPTOR`, `PN_QUIRK_SLOW_DYNAMIC_PIPELINE`, `PN_QUIRK_HOST_SIGNALED_TIMELINE`, `PN_QUIRK_PREFER_AFBC_READONLY`, `PN_QUIRK_NO_NATIVE_BCN`, `PN_QUIRK_NO_PLACED_MEMORY`, `PN_QUIRK_SCALED_VERTEX_CVT`, and `PN_QUIRK_PANEL_REFRESH_CAP`.

## `ShadowBufferPool` non-UMA fallback

Previously, guest memory aliasing relied on `VK_EXT_map_memory_placed` or exported host file-descriptor aliasing (`ExportedAlias`). Stock drivers on Mali and many non-Qualcomm SoCs lack both extensions.

`PnMemStrategy::ShadowBufferPool` (`engine/gfx/vk_android/vka_shadow.c`) handles GPUs without placed or aliased guest mappings:

- Allocates coherent host-visible `VkBuffer` slabs backed by device-accessible staging memory
- Stages guest writes cleanly on CPU-to-GPU upload boundaries without relying on host pointer placement
- Supports explicit conformance forcing (`forceShadow=true`) so non-Mali devices can exercise the exact `ShadowBufferPool` upload path

## Rust BC1 to BC7 software texture decoder

Switch games store compressed textures in BC1 through BC7 (`NVN` block-compressed formats), while mobile GPUs without desktop BC support cannot sample those formats natively.

`crates/rt-gpu-hal/src/bcn.rs` implements a deterministic Rust software BC1 to BC7 decoder exported to C through `vka_bcn_fallback.c`:

- `pn_bcn_is_nvn_format`: identifies compressed NVN formats handled by the fallback path
- `pn_bcn_format_info`: reports block dimensions, bytes per block, and decompressed Vulkan target format (`Rgba8Unorm`, `Rgba8Srgb`, `R8Unorm`, `R8Snorm`, `Rg8Unorm`, `Rg8Snorm`, `Rgba16Sfloat`)
- `pn_bcn_decode_surface`: decodes full 2D surfaces and mip levels into uncompressed RGBA/R/RG pixels before staging

## Vulkan 1.2 device fallback

`engine/gfx/vk_android/vka_dev.c` no longer hard-rejects devices whose Vulkan loader or driver reports `VK_API_VERSION_1_2` instead of `1.3`. When a device reports Vulkan 1.2, the device setup path falls back to the promoted KHR/EXT extensions (`VK_KHR_dynamic_rendering`, `VK_KHR_synchronization2`, `VK_KHR_timeline_semaphore`, `VK_EXT_extended_dynamic_state`, and related extensions) whenever the driver advertises them.

## Verification status on Mali

The HAL, `ShadowBufferPool`, BCn software decoder, and Vulkan 1.2 paths were tested in Simulated Stock-Mali mode (`forceShadow=true`, `forceBcnFallback=true`, `forceNoNullDesc=true`) via the [conformance suite](conformance-suite.md) on an AYN Thor (Android 13) on 2026-12-13, passing 8/8 scenarios.

Real Mali hardware (both `MaliStock` and `MaliPanVk`) should behave identically under these quirks and fallbacks, and real-device community verification on Mali phones and handhelds is still pending. See [gpu-drivers.md](../players/faq/gpu-drivers.md) and [rendering.md](../reference/rendering.md) for driver diagnostics.

The Multi-GPU HAL and Mali groundwork were designed and built by [davdxpx](https://github.com/davdxpx), building on upstream Vulkan runtime work by [igawa6](https://github.com/igawa6).
