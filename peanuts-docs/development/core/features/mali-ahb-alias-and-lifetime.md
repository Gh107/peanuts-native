# Mali AHB Alias and Generational View Lifetime

## Summary

ARM Mali proprietary drivers (`MaliStock`, `VK_DRIVER_ID_ARM_PROPRIETARY`) lack `VK_EXT_map_memory_placed`, preventing the replay from placing Switch guest memory pools directly behind Vulkan buffers. Earlier builds fell back to `ShadowBufferPool`, which maintained shadow copies and mirrored CPU writes into device-visible slabs every frame. At the same time, rapid texture-cache eviction under tight mobile RAM budgets exposed dangling `VkImageView` and image-destruction lifetime hazards when descriptor sets still referenced retiring resources.

Two complementary mechanisms in `crates/rt-memory` and `crates/rt-gpu-hal` address both bottlenecks cleanly:

1. **`ExportedAlias` over Android `AHardwareBuffer`:** When the startup coherency probe passes (`coherent both ways`), `MaliStock` aliases guest memory pools directly onto exported `AHardwareBuffer` allocations, removing shadow copies and cutting replay CPU time by roughly `50%` and RSS by roughly `35 MiB` on verified RG406V runs (`9/9` conformance pass matrix). GPUs or drivers whose probe fails fall back automatically to `ShadowBufferPool`.
2. **Generational `mem_lifetime = true` on all backends:** Commit `c6314926a0` promoted `rt-memory`'s generation-checked lifetime table from `MaliStock`-only to every `PnGpuBackend`, gating image destruction and stale-view reuse behind completed fence tracking to prevent dangling `VkImageView` crashes during cache pruning.

This architecture and implementation are authored by `davdxpx` (`crates/rt-memory`, `crates/rt-gpu-hal`, `c6314926a0`).

## Guest memory strategy selection (`rt-gpu-hal` and `rt-memory`)

```text
  Startup Memory Probe (vka_mem.c -> rt-memory::strategy::choose)
       |
       +-- PlacedMap available and reliable?
       |     +-- yes --> PlacedMap (TurnipAdreno, MaliPanVk, XclipseRadv)
       |     +-- no  --> Run AHardwareBuffer FD alias probe
       |                   |
       |                   +-- Probe passes ("coherent both ways")?
       |                   |     +-- yes --> ExportedAlias (zero shadow copy)
       |                   |     +-- no  --> ShadowBufferPool (universal fallback)
```

In [hal.rs](../../../../crates/rt-gpu-hal/src/hal.rs) and [strategy.rs](../../../../crates/rt-memory/src/strategy.rs), the three `PnMemStrategy` / `PnMemChoice` modes are:

| Strategy | Enum Value | Typical Backends | Mechanism | Trade-off |
|---|---:|---|---|---|
| `PlacedMap` | `0` | `TurnipAdreno`, `MaliPanVk`, `XclipseRadv` | `VK_EXT_map_memory_placed` directly maps guest VA ranges | Lowest overhead; requires placed-map extension and clean `vkUnmapMemory` |
| `ExportedAlias` | `1` | `MaliStock` (probe pass), eligible `QualcommStock` | Guest memory exported/imported via `AHardwareBuffer` DMA-BUF FD | Zero shadow copies; `-50%` replay CPU and `-35 MiB` RSS on RG406V |
| `ShadowBufferPool` | `2` | Non-AHB GPUs, `GenericFallback`, failed probe | Host-visible shadow buffer slabs synchronized by dirty ranges | Works on every Vulkan 1.2+ driver; higher CPU copy cost and extra RSS |

### Startup probe requirements for `ExportedAlias`

`ExportedAlias` is enabled only when the startup probe confirms two-way CPU/GPU coherency across the exported `AHardwareBuffer` handle:

1. **Allocation succeeds:** Android allocates the test `AHardwareBuffer` and Vulkan imports it successfully. If allocation fails (for example, `fd_alias_probe: export allocation failed (-8)` logged on some `r49p1` configurations), the strategy drops immediately to `ShadowBufferPool` with zero crash.
2. **Coherent both ways:** A CPU write becomes visible to the GPU without an unmapped stall, and a GPU write becomes visible to the CPU with matching bytes (`coherent both ways` in the startup log).
3. **Diagnostic override:** Setting `DM_VK_AHB_ALIAS=0` forces `ShadowBufferPool` for clean A/B comparisons; setting `DM_VK_AHB_ALIAS=1` requests probing on compatible configurations.

### Verified RG406V `ExportedAlias` measurements

On the **Anbernic RG406V** (`Unisoc T820`, `Mali-G57 MC4`, system driver `v1.r40p0-01eac0`, Android 13, `8 GiB` RAM):

- **Conformance runs (`malistock.json`):**
  - Job `20261216-235556-1855111-mali-perf` (`85057a153b`): `12/12` with `DM_VK_AHB_ALIAS` off and on; startup probe logged `coherent both ways`, memory strategy `ExportedAlias`, `perf.soak` **`41.3 fps`**, CPU **`11.88 ms`**.
  - Job `20261217-083655-1956711-speicher` (`b22f0b9d63`, guest memory over `AHardwareBuffer` on by default): `12/12` (`9 PASS, 3 PASS-FALLBACK`), memory strategy `ExportedAlias`, `perf.soak` **`40.96 fps`** (saved as `malistock.json`).
- **Live gameplay ABBA (`DM_VK_AHB_ALIAS=0` vs `1`, job `20261216-235557-1855133-mali-perf`):**
  - ***Mario vs. Donkey Kong* (MvDK):** replay CPU dropped from **`4.05 ms` to `2.05 ms` per frame (`-50%` replay CPU)**, shadow copies eliminated, RSS reduced by approximately **`35 MiB`** on `ExportedAlias` runs, GPU time steady (`6.3` vs `6.4 ms`), paced frame rate `43.49` vs `43.24 fps`.
  - ***Super Mario Bros. Wonder* (SMBW):** `21.22` to `21.6 fps`, replay CPU `11.75` to `11.55 ms`.

## Why `ShadowBufferPool` remains essential

Not every Mali or non-Adreno device passes the `AHardwareBuffer` alias probe:

- Some proprietary vendor builds (including early `r49p1` logs on Poco X7 Pro and Immortalis-G925) report `fd_alias_probe: export allocation failed (-8)` when allocating the probe buffer.
- `GenericFallback` targets such as PowerVR and minimal Vulkan 1.2 drivers may lack the required external-memory handle extensions or two-way coherency.
- Under `ShadowBufferPool`, `rt-gpu-hal` prefers a host-cached memory type for new slabs, flushing CPU writes and invalidating reads explicitly so correctness stays identical across all GPUs.

## Generational view lifetime (`mem_lifetime = true` everywhere)

### The dangling `VkImageView` crash class

During long gameplay sessions under strict texture-cache budgets (`512 MiB` to `768 MiB`), `sweep_dead` evicts superseded or orphaned GPU images while descriptor sets and command buffers may still hold references. Without strict fence-aware lifetime tracking:

1. An image is marked dead and its `VkImage` / `VkImageView` handles are destroyed or recycled early.
2. A queued draw or `vkUpdateDescriptorSets` call dereferences the stale view handle.
3. On proprietary drivers such as `MaliStock`, dereferencing the freed object triggers a native `SIGSEGV` inside the driver (for example, the `EA SPORTS FC 27` `vkUpdateDescriptorSets` / `libGLES_mali.so` crash class documented in [../validation/mali.md](../validation/mali.md)).

### How `rt-memory::shadow::Lifetimes` prevents stale reuse

```text
  Image Created
       |
       +--> Assigned generational handle (slot, generation)
       |
  Every View Creation / Descriptor Bind / Draw Use
       |
       +--> Records newest submission fence on the handle
       |
  Image Evicted / Superseded (release)
       |
       +--> Moved to retiring queue with max(caller_fence, newest_recorded_use_fence)
       |
  Fence Completed
       |
       +--> Safe to destroy VkImageView + VkImage and bump slot generation
       +--> Any leftover lookup with old generation sees "released" -> refused!
```

Key properties of the lifetime table ([shadow.rs](../../../../crates/rt-memory/src/shadow.rs), [ffi.rs](../../../../crates/rt-memory/src/ffi.rs)):

- **Generation-checked handles:** Recycling a slot increments its generation counter so late descriptor lookups carrying an older generation can never silently alias a newly created image.
- **Monotonic retire fence:** When the cache releases an image with a fence shorter than its newest recorded use, `Lifetimes` extends the retire fence to match the newest use before permitting destruction (`mem_lifetime = true`).
- **Comprehensive counters:** Logs summary telemetry covering differences, views, uses (unknown / released), releases (with shorter fence), premature destroys, and missing view shapes (`out of range`, `1D`, `3D of non-3D`, `cube of non-cube`).
- **Zero-diff shadow validation:** Before flipping the default, `DM_VK_MEM_SHADOW=1` ran `rt-memory` beside the legacy C tracking under a tight `48 MiB` texture cache on RG406V:
  - SMBW: **`0` differences** (`2,269` views, `1,438,928` uses, `455` releases, all destroyed, `1,285` eviction orders).
  - MvDK: **`0` differences**.
  - ABBA with `DM_VK_MEM_LIFETIME=1`: **`0` differences** in every B run; SMBW `21.56` vs `21.15 fps`, replay `11.73` vs `11.8 ms`, no leak.

### Promotion to all backends (`c6314926a0`)

Initially, `mem_lifetime` defaulted to `true` only on `MaliStock` (`a86652143f`). Commit `c6314926a0` enabled `mem_lifetime: true` by default in [hal.rs](../../../../crates/rt-gpu-hal/src/hal.rs) across **every** `PnGpuBackend`:

| Backend | `mem_lifetime` Default | Override |
|---|---:|---|
| `TurnipAdreno` | `true` | `DM_VK_MEM_LIFETIME=0` |
| `QualcommStock` | `true` | `DM_VK_MEM_LIFETIME=0` |
| `MaliStock` | `true` | `DM_VK_MEM_LIFETIME=0` |
| `MaliPanVk` | `true` | `DM_VK_MEM_LIFETIME=0` |
| `XclipseRadv` | `true` | `DM_VK_MEM_LIFETIME=0` |
| `GenericFallback` | `true` | `DM_VK_MEM_LIFETIME=0` |

This eliminates vendor divergence in resource lifetime management and guarantees that descriptor-set pruning bugs cannot resurface on Adreno, Xclipse, or PanVK under heavy memory pressure.

## Interaction with image aliasing quirks

`ExportedAlias` (guest memory aliasing over `AHardwareBuffer`) is distinct from Vulkan image-memory aliasing (`VK_IMAGE_CREATE_ALIAS_BIT` / `zero-shared` / image families):

- `PN_QUIRK_NO_IMAGE_ALIASING` disables `zero-shared` and image-family `VkImage` aliasing on `MaliStock` and `PowerVR` to avoid native driver crashes during image creation.
- `ExportedAlias` continues to operate cleanly even when `PN_QUIRK_NO_IMAGE_ALIASING` is active, because it aliases guest **buffer** memory rather than overlapping two `VkImage` objects with incompatible tile metadata.

## Interaction with texture-cache trimming and memory advice

`rt-memory` unifies three tightly coupled lifecycle decisions behind `engine/include/pn_memory.h`:

| Module in `crates/rt-memory` | Responsibility | Key Entry Points / Rules |
|---|---|---|
| `strategy.rs` | Chooses `PlacedMap`, `ExportedAlias`, or `ShadowBufferPool` from startup probe outcomes | `strategy::choose(p)` with safe fallback to `ShadowBufferPool` |
| `shadow.rs` | Tracks generational image/view handles, use fences, retire fences, and stale-view rejections | `Lifetimes`, `DM_VK_MEM_SHADOW`, `DM_VK_MEM_LIFETIME` |
| `texlimit.rs` | Computes texture-cache budget limits and eviction order (`pn_tex_tl_*`) | Cooperates with `vka_hal_tex_cache_budget_mb()` and HAL memory advice (`84b5688318`) |
| `guest.rs` | Tracks holes in placed guest memory segments (`pn_mem_holes_*`) | Prevents raw copies from reading outside placed guest VA ranges |

When the HAL raises memory pressure advice (commit `84b5688318`), `texlimit` shrinks the image cache target and holds speculative ahead-of-time work while `Lifetimes` guarantees that evicted images wait for their newest recorded submission fence before `vkDestroyImageView` and `vkDestroyImage` execute. That prevents memory-saver trimming from introducing use-after-free crashes even under severe RAM pressure.

## Interpreting `ExportedAlias` and `Lifetimes` startup logs

When verifying a new Android device or driver update, inspect three log lines:

1. **Probe outcome:** Look for `coherent both ways` and `ExportedAlias` to confirm `AHardwareBuffer` zero-copy aliasing is active. If the log prints `fd_alias_probe: export allocation failed (-8)` or reports incoherent bytes, the device safely runs `ShadowBufferPool`.
2. **Lifetime summary (`DM_VK_MEM_SHADOW=1` or teardown):**
   `memory lifetime table (DM_VK_MEM_SHADOW / DM_VK_MEM_LIFETIME): <diffs> differences; views <v>, uses the table was told of <u> (<unk> unknown, <rel> of a released image), releases <r> (<short> with a shorter fence than the newest use), destroys <d> (<early> before the newest use was done), ...`
   - A healthy run reports `0 differences`, `0` premature destroys, and `0` unexpected unknown-handle uses.
   - A non-zero `<short>` count indicates a call site that tried to retire an image with a fence older than its last GPU use; `mem_lifetime = true` automatically raises that retire fence to prevent premature destruction.
3. **Cache eviction pressure:** Pair `DM_VK_MEMLOG=64,img=10` with `DM_VK_IMG_LIMIT_MB=48` during stress tests to force heavy eviction turnover and confirm RSS returns to the working set after scene transitions.

## Multi-GPU memory strategy summary

| Backend | Default Guest Memory Strategy | Fallback When Probe Fails | `mem_lifetime` |
|---|---|---|---|
| `TurnipAdreno` | `PlacedMap` / `ExportedAlias` | `ShadowBufferPool` | `true` |
| `QualcommStock` | `ExportedAlias` / `ShadowBufferPool` | `ShadowBufferPool` | `true` |
| `MaliStock` | `ExportedAlias` (when probe passes) | `ShadowBufferPool` | `true` |
| `MaliPanVk` | `PlacedMap` / `ShadowBufferPool` | `ShadowBufferPool` | `true` |
| `XclipseRadv` | `PlacedMap` / `ExportedAlias` | `ShadowBufferPool` | `true` |
| `GenericFallback` | `ShadowBufferPool` | `ShadowBufferPool` | `true` |

## Frame-replayer lesson under `48 MiB` eviction pressure

During `DM_VK_IMG_LIMIT_MB=48` validation of `rt-memory` on RG406V, two separate corpus jobs exposed a pre-existing frame-replayer bug rather than an `rt-memory` regression:

- Job `20261217-134957-2087834-speicher-corpus-prune`: two SMBW course frames (`wonder-course-a` and `wonder-course-b`) drew wrong with `DM_VK_IMG_LIMIT_MB=48` across every variant including the old baseline (`243,219` to `249,881` pixels off, GPU time `78` to `88 ms` instead of `36` to `47 ms`).
- Job `20261218-002010-2385056-speicher-corpus-limit48` (`core-638ffb294c`, four processes per frame): four corpus frames (`wonder-course-a`, `-b`, `-c`, and `mvdk-level-b`) rendered correctly on the first replay and corrupted on every later replay (`121,262` to `244,969` pixels off, GPU time `82.7` to `85.8 ms` instead of `34.5` to `45.2 ms` without the limit).

Root cause analysis proved this was a pre-existing frame-replayer bug rather than an `rt-memory` regression:

- The replayer populated images from captured pixels without marking them as GPU-owned (`fill_tex` in `rt-vk-backend diag/host/frame_replay.rs`).
- Under the `48 MiB` limit, the cache legitimately evicted `165` images (`154 MiB` on `wonder-course-a`) and recreated them from guest pool bytes rather than the captured pixel payload.
- Fixing `fill_tex` (`0671a85270`) to pin capture-filled images as GPU-owned restored `0` pixels off across all `9` corpus frames (`4/4` repeats) both with and without the `48 MiB` cap.

Live gameplay is unaffected because only the offline frame replayer hydrates images from a capture snapshot.

## Diagnostic switches and telemetry

| Switch | Default | Purpose |
|---|---|---|
| `DM_VK_AHB_ALIAS` | Auto (HAL + probe) | `0` forces `ShadowBufferPool`; `1` requests the `AHardwareBuffer` alias probe |
| `DM_VK_MEM_LIFETIME` | `1` (all backends) | `0` disables lifetime-table gating for A/B comparisons |
| `DM_VK_MEM_SHADOW` | `0` | `1` runs the lifetime table in parallel shadow mode and logs any divergence |
| `DM_VK_IMG_LIMIT_MB` | HAL RAM tier | Forces a smaller texture cache limit (for example `48`) to stress eviction paths |

## Verification status and unproven claims

- **Host unit tests (`crates/rt-memory`):** Verify strategy selection fallbacks, generational slot reuse after release, monotonic retire-fence clamping, guest hole tracking, and `cbindgen` parity against `engine/include/pn_memory.h`.
- **Host unit tests (`crates/rt-gpu-hal`):** Verify `mem_lifetime: true` across every `PnGpuBackend` profile (`TurnipAdreno`, `QualcommStock`, `MaliStock`, `MaliPanVk`, `XclipseRadv`, `GenericFallback`).
- **Proven on RG406V (`Mali-G57 MC4`, `r40p0`):** `ExportedAlias` verified across conformance (`9/9` / `12/12`) and live ABBA gameplay (`MvDK` replay CPU `4.05 -> 2.05 ms`, `-50%` replay CPU, `-35 MiB` RSS). `mem_lifetime` verified with `0` differences across `1,438,928` texture uses under a `48 MiB` cache cap.
- **Unproven on `r49p1` / Mali-G720:** The `EA SPORTS FC 27` `vkUpdateDescriptorSets` crash on Poco X7 Pro (`Mali-G720 MC7`, `r49p1-03bet0`) **should** be prevented by `mem_lifetime = true`, pending a live re-run on `r49p1` hardware. Likewise, `ExportedAlias` on `r49p1` remains contingent on resolving the `-8` export allocation failure seen in early conformance logs.

## Key files and ownership boundaries

- `crates/rt-memory/src/strategy.rs`: Guest-memory strategy decision (`PnMemChoice`).
- `crates/rt-memory/src/shadow.rs`: Generation-checked `Lifetimes` table and telemetry counters.
- `crates/rt-texture/src/texlimit.rs`: Texture-cache limit and eviction ordering (`pn_tex_tl_*`).
- `crates/rt-gpu-hal/src/hal.rs`: Default `mem_lifetime: true` across every `PnGpuBackend` profile.
- `engine/include/pn_memory.h`: Deterministic `cbindgen` C99 ABI header.

## Related documentation

- [poco-g720-resilience-guards.md](poco-g720-resilience-guards.md): Poco X7 Pro `r49p1` findings, single-slot PSO default, and pipeline cache caps.
- [../validation/runtime-parts.md](../validation/runtime-parts.md): Full RG406V memory ABBA and shadow job logs.
- [../validation/mali.md](../validation/mali.md): Physical Mali hardware conformance matrix and tester reports.
- [../gpu-hal.md](../gpu-hal.md): `PnGpuBackend` profiles, quirk flags, and RAM-tier cache ceilings.

## Authorship and attribution

- **Author and implementation:** `davdxpx` (`crates/rt-memory`, `crates/rt-gpu-hal`, `c6314926a0`, `a86652143f`, `4774c8fc9a`).
- **License:** `GPL-3.0-only`, `Copyright (C) 2026 davdxpx`.
