# Standalone Conformance & Hardware Compatibility Lab (`nxconformance`)

The Standalone Conformance & Hardware Compatibility Lab provides a deterministic, game-free verification harness for Peanuts Native's Vulkan HAL, memory aliasing fallbacks, BC1 to BC7 software decoders, render-graph coalescing, thermal/memory adaptation, and Lossless Scaling frame-generation pipeline. It pairs the native CLI binary `app/host/nxconformance.c` and Android flavor `dev.peanuts.android.conformance` (`ConformanceActivity.java`) with `crates/rt-vk-backend/src/diag/host/conformance.rs` and `rt-vk-backend diag/host/readiness.rs` (`nxhost_vk_hal_probe`).

```text
  +-----------------------------------+      +------------------------------------+
  | Shell / ADB Runner                |      | Standalone Android APK             |
  | app/host/nxconformance.c          |      | dev.peanuts.android.conformance    |
  | (--filter <id>, --out <json>)     |      | (ConformanceActivity.java)         |
  +-----------------+-----------------+      +-----------------+------------------+
                    |                                          |
                    |                        Collects /proc/meminfo, Battery,
                    |                        PowerManager thermal, Display Hz & SoC
                    |                                          |
                    +--------------------+---------------------+
                                         |
                                         v
  +-------------------------------------------------------------------------------+
  | Pre-Init HAL Probe: nxhost_vk_hal_probe() (crates/rt-vk-backend/src/diag/host/readiness.rs)
  | Runs BEFORE vka_init() -> embeds "peanuts-hal-probe/1" even on Vulkan 1.1/1.2 |
  +--------------------------------------+----------------------------------------+
                                         |
                                         v
  +-------------------------------------------------------------------------------+
  | Scenario Registry: rt-vk-backend diag/host/conformance.rs (SCENARIOS)         |
  | hal.probe | hal.adaptive | mem.alias | mem.leak_10k | tex.rgba_bcn |          |
  | tex.rt_linger | rg.coalesce | perf.soak | fg.chain_smoke |                    |
  | gfx.clear.readback | hal.watchdog | tex.layers | queue.waits | buf.fill |       |
  | tex.lone_rt | gfx.depth_equal | pipe.bake_once | tex.bc5_keep                  |
  +--------------------------------------+----------------------------------------+
                                         |
                                         v
                      conformance-report.json ("peanuts-conformance/2")
                      (Standard Mode vs Simulated Mali Mode isolated)
```

## Design rationale: why synthetic probes complement commercial gameplay

Real Switch game testing (`device_smoke.py` and gameplay playtests) remains mandatory before release, yet relying on commercial games alone creates four severe bottlenecks for multi-GPU bring-up and Rust modularization:

1. **Eliminating game noise and RNG**: Commercial titles introduce asynchronous asset streaming, shader compilation warm-state variance, dynamic resolution scaling, save-state drift, and input jitter. Synthetic NVN command buffers (`conf_rec` / `OP_*`) and embedded SPIR-V modules (`vka_selftest_spv.h`) isolate single subsystems deterministically.
2. **Zero-dump community accessibility**: Contributors testing ARM Mali (`MaliStock`, `MaliPanVk`), Samsung Xclipse (SPAL or Mesa RADV), Qualcomm proprietary drivers, or PowerVR devices do not need Switch game dumps, decryption keys, or firmware to capture full driver profiles and run all probes in ~3.5 to 4.1 seconds.
3. **Rapid fault localization**: When a device renders corrupted textures or leaks memory, running `hal.probe`, `mem.alias`, `tex.rgba_bcn`, and `fg.chain_smoke` pinpoints in seconds whether the root cause is memory aliasing, partial BCn format support, missing `nullDescriptor`, or render-pass splitting.
4. **C-to-Rust parity gating**: Every migrated crate (`rt-gpu-hal`, `rt-framegen`, `rt-config`) exercises the exact same scenarios and thresholds against hardware and simulated fallback modes.

## Distribution targets and C/Java entry points

Two first-class entry points invoke `nxhost_vk_conformance(ANativeWindow *w, const char *filter, const char *json_out)` and `nxhost_conformance_run(...)`:

```c
// crates/rt-vk-backend/src/diag/host/readiness.rs
int nxhost_vk_hal_probe(char *json_buf, int cap);

// crates/rt-vk-backend/src/diag/host/conformance.rs
int nxhost_vk_conformance(ANativeWindow *w, const char *filter, const char *json_out);
int nxhost_conformance_run(const char *filter, const char *out_json_path,
                           int force_shadow, int force_bcn_fallback, int force_no_null_desc);

// engine/gfx/vk_android/vka_draw.c (renderpass & barrier counters)
void vka_rp_stats(uint64_t *rp, uint64_t *bar_full, uint64_t *bar_scoped, uint64_t *bar_kept);
```

- **Native CLI binary (`app/host/nxconformance.c`)**: Links `libnxhost.so` for headless execution over `adb shell` or CI hardware benches, accepting `--filter <prefix>` (or positional filter) and `--out <path>` (or emitting JSON to `stdout` when `--out` is omitted).
- **Standalone Android APK (`dev.peanuts.android.conformance`)**: Defined in `app/src/conformance/AndroidManifest.xml` and driven by `app/src/main/java/dev/peanuts/app/ConformanceActivity.java`, decoupled from game profiles (`HalSummary`, `PerfMetrics`, `ScenarioResult`, `ReportData`). Built with:

```sh
./gradlew apk -PnxApp=conformance -PnxGenericHost=true -PnxPackEngine=fake -PnxLabel="Peanuts Conformance" -PnxVersion="$(tr -d '\r\n' < ../VERSION)"
```

This produces `app/out/peanuts-native-conformance.apk` (`24,012,189 B` packaged at `core-0.1.2`, commit `b1a76da6d0a9`). CI builds this artifact on `.github/workflows/conformance-apk.yml` and validates packaging integrity with `scripts/check-apk-holes.py` and `aapt2`.

### Android host context variables

Before invoking `nxhost_conformance_run`, `ConformanceActivity.java` populates system properties unavailable from inside unprivileged C stdio:

| Environment Variable | Source in `ConformanceActivity` | Target JSON Field |
|---|---|---|
| `NX_CONF_SOC` | `ro.soc.model` / `ro.board.platform` | `device.soc` |
| `NX_CONF_MEMORY_CLASS_MB` / `NX_CONF_LARGE_MEMORY_CLASS_MB` | `ActivityManager.getMemoryClass()` / `getLargeMemoryClass()` | `device.memory_class_mb`, `device.large_memory_class_mb` |
| `NX_CONF_LOW_RAM_DEVICE` | `ActivityManager.isLowRamDevice()` | `device.low_ram_device` |
| `NX_CONF_THERMAL_STATUS` | `PowerManager.getCurrentThermalStatus()` | `device.thermal_status_start` |
| `NX_CONF_BATTERY_PCT` / `NX_CONF_CHARGING` | `BatteryManager` (`CAPACITY` / `STATUS`) | `device.battery_pct`, `device.charging` |
| `NX_CONF_REFRESH_HZ` | `Display.getRefreshRate()` | `device.refresh_hz` |

`ConformanceActivity` parses the resulting `conformance-report.json` into `ReportData` (`HalSummary`, `PerfMetrics`, `List<ScenarioResult>`) and displays live pass/fallback/fail badges alongside memory, thermal, and FPS telemetry cards.

## Execution modes and Simulation vs Native isolation

`ConformanceActivity` exposes two primary modes plus one-tap `conformance-report.json` sharing via `LogProvider`:

1. **Standard Mode**: Runs all scenarios against the device's real Vulkan driver, `PnGpuBackend`, `PnMemStrategy`, and hardware `bcn_native_mask`.
2. **Simulated Mali Mode**: Invokes `nxhost_conformance_run(filter, out_path, 1, 1, 1)`, setting `DM_VK_FORCE_SHADOW=1`, `DM_VK_FORCE_BCN_FALLBACK=1`, and `DM_VK_FORCE_NO_NULL_DESC=1` (`vka_hal_reapply_overrides` + `lsfg_chain_set_force_dummy(1)`). This forces `ShadowBufferPool`, Rust `BC1` to `BC7` software decoding, and the 1x1 dummy descriptor LSFG fallback on any Snapdragon or Xclipse phone.

To prevent simulated fallback passes on Qualcomm hardware from being miscounted as real ARM Mali hardware passes in compatibility matrices, `rt-vk-backend diag/host/conformance.rs` records three orthogonal fields per scenario:

- **`path`**: Exact runtime code path exercised: `"native"`, `"placed"`, `"aliased"`, `"shadow"`, `"bcn_transcode"`, or `"dummy_desc"`.
- **`simulated`**: Boolean (`true` when `force_shadow`, `force_bcn_fallback`, or `force_no_null_desc` forced that path; `false` when the real hardware/driver selected it natively).
- **`status`**: Upgrades a pass to `"PASS-FALLBACK"` whenever `path` is `"shadow"`, `"bcn_transcode"`, or `"dummy_desc"`, incrementing both `summary.passed` and `summary.passed_fallback`.

## Synthetic NVN replay harness (`rt-vk-backend diag/host/conformance.rs`)

Rather than mocking Vulkan calls, `rt-vk-backend diag/host/conformance.rs` drives the production NVN-to-Vulkan replay queue (`gpb_queue_activate`, `gpb_sub_begin`, `gpb_exec`, `gpb_sub_commit`, `gpb_wait`, `gpb_finish`):

- **Guest memory pool allocator (`Pool` in `conformance/scene.rs`)**: Allocates anonymous guest pages via `mmap`, registers them with `gpb_pool_add` / `gpb_pool_need`, and probes `vka_addr()`. When neither `PlacedMap` nor `ExportedAlias` is available (or when `ShadowBufferPool` is forced), it seamlessly falls back to `vka_mem_mapped(size)` so non-placed drivers exercise their production path.
- **In-memory shader library (`programs` in `diag/host/scene.rs`, shared with the self-test)**: Assembles a valid shader library image of `tri.vert`, `tri.frag` (with the tint 1, 0, 1, 1) and `fill.comp` from `diag/host/shaders/` and registers them via `vka_shlib_check_abi` and `vka_shader_make`.
- **Hardware power & thermal readers**: `conf_power_w()` reads `/sys/class/power_supply/battery/current_now` and `voltage_now` (falling back to `power_now`); `conf_temp_c()` scans `/sys/class/thermal/thermal_zone0..15` for `gpu`/`soc`/`cpu` zones; `conf_rss_hwm_mb()` reads `VmHWM:` from `/proc/self/status`.

## Report schema (`peanuts-conformance/2` and `peanuts-hal-probe/1`)

Every run emits a privacy-safe JSON document containing zero Switch keys, title IDs, user files, or device serial numbers.

### Top-level `peanuts-conformance/2` structure

| Section | Fields | Notes |
|---|---|---|
| Top-level metadata | `format` (`"peanuts-conformance/2"`), `app_version`, `commit`, `filter`, `platform` (`"android"`), `arch` (`"aarch64"` / `"x86_64"` / `"arm"`), `vulkan_impl` | `vulkan_impl` resolves to `"native"`, `"mesa:turnip"`, `"mesa:panvk"`, or `"mesa:radv"` |
| `device` | `model`, `soc`, `android_api`, `gpu_vendor`, `gpu_renderer`, `driver_name`, `driver_version`, `driver_id`, `selected_backend`, `memory_strategy`, `ram_total_mb`, `ram_available_start_mb`, `swap_total_mb`, `memory_class_mb`, `large_memory_class_mb`, `low_ram_device`, `thermal_status_start`, `battery_pct`, `charging`, `refresh_hz` | Collected from `/proc/meminfo`, `/sys/class/power_supply/battery/`, and `ConformanceActivity` env properties |
| `simulation` | `force_shadow`, `force_bcn_fallback`, `force_no_null_desc`, `bcn_fallback_active` | Explicit boolean flags separating simulated runs from native hardware runs |
| `driver_profile` | Full embedded `peanuts-hal-probe/1` object | Captured **before** `vka_init()` so Vulkan 1.0/1.1/1.2 or non-placed devices never abort before reporting |
| `summary` | `passed` (includes `PASS` + `PASS-FALLBACK`), `passed_fallback`, `failed`, `skipped`, `duration_sec` | Aggregate suite counts and wall-clock runtime |
| `perf_micro_soak` | `fps_avg`, `cpu_frame_ms`, `gpu_frame_ms`, `power_w_avg`, `temp_delta_c`, `rss_delta_mb` | Populated from `perf.soak` (`null` when filtered out) |
| `results[]` | `id`, `version`, `category`, `status`, `path`, `simulated`, `ms`, `rss_peak_mb`, `mem_available_end_mb`, `detail`, plus optional `rp_delta`, `bar_full_delta`, `bar_scoped_delta`, `bar_kept_delta` | `rss_peak_mb` tracks `fmax(VmHWM, rss_before, rss_after)` |

### Embedded `peanuts-hal-probe/1` payload (`rt-vk-backend diag/host/readiness.rs`)

`nxhost_vk_hal_probe()` opens `libvulkan.so` (or active custom driver), creates a minimal `VkInstance`, and inspects the physical device without calling `vka_init()`:

| `peanuts-hal-probe/1` Section | Verified Fields Emitted | Purpose in Compatibility Matrix |
|---|---|---|
| **Identity** | `vk_instance`, `vk_api`, `vulkan_tier` (`"1.3+"` / `"1.1/1.2"` / `"1.0"`), `gpu_name`, `vendor_id`, `device_id`, `driver_id`, `driver_version`, `driver_name`, `driver_info`, `conformance_version`, `custom_driver_tag`, `selected_backend`, `memory_strategy` | Pinpoints exact driver release, custom Turnip/RADV tag, and HAL classification |
| **`memory`** | `placed_advertised`, `placed_usable`, `placed_unadvertised`, `placed_probe`, `fd_alias_usable`, `fd_alias_probe`, `map2_available`, `min_placed_alignment`, `device_local_mib`, `max_memory_allocation_count`, `max_memory_allocation_size`, `heaps[]`, `types[]` | Verifies whether `VK_EXT_map_memory_placed` or FD aliasing works in practice (catching PanVK false positives and Qualcomm `512.863` unadvertised support) |
| **`extensions`** | `extension_count`, `extensions[]` | Complete device extension inventory for offline feature checks |
| **`formats`** | `bcn`, `astc`, `color_storage`, `depth`, `vertex_scaled` (6 `USCALED`/`SSCALED` formats), `scaled_vertex_missing_count`, `requires_scaled_vertex_convert` | Exposes partial BCn support (e.g., Xclipse SPAL `BC1`-`BC3`), `D24S8`, `R8`/`RGBA8`/`RGBA16F` LSFG storage support, and Adreno scaled vertex availability |
| **`subgroups`** | `size`, `min_size`, `max_size`, `supported_stages`, `supported_operations`, `quad_in_all_stages`, `required_size_stages`, `subgroup_size_control_ext`, `ops` (`basic`, `vote`, `arithmetic`, `ballot`, `shuffle`, `shuffle_relative`, `clustered`, `quad`) | Guides shader subgroup lowering (16-lane Mali vs 32/64-lane Adreno/Xclipse) |
| **`limits`** | `maxImageDimension2D`, `maxImageDimension3D`, `maxImageDimensionCube`, `maxImageArrayLayers`, `maxComputeSharedMemorySize`, `maxComputeWorkGroupCount`, `maxComputeWorkGroupInvocations`, `maxUniformBufferRange`, `maxStorageBufferRange`, `minUniformBufferOffsetAlignment`, `minStorageBufferOffsetAlignment`, `maxPerStageDescriptorSampledImages`, `maxPerStageDescriptorStorageImages`, `maxBoundDescriptorSets`, `maxPushConstantsSize`, `maxPushDescriptors`, `maxVertexInputBindings`, `maxVertexInputAttributes`, `maxMemoryAllocationCount`, `maxSamplerAllocationCount`, `sparseAddressSpaceMiB`, `timestampPeriod`, `timestampComputeAndGraphics`, `maxMeshSharedMemorySize`, `maxTaskSharedMemorySize`, `queue_graphicsCompute`, `queue_sparseBinding`, `sparse_standard2DBlockShape`, `sparse_nonResidentStrict`, `sparse_residencyImages` | Detects hardware constraints such as `maxComputeSharedMemorySize <= 16 KiB` or `maxPushConstantsSize < 256` |
| **`features`** | 42 boolean flags (`textureCompressionBC`, `textureCompressionASTC_LDR`, `textureCompressionETC2`, `geometryShader`, `tessellationShader`, `shaderInt64`, `shaderInt16`, `shaderFloat64`, `shaderStorageImage*`, `dualSrcBlend`, `logicOp`, `depthClamp`, `fillModeNonSolid`, `multiViewport`, `imageCubeArray`, `independentBlend`, `sparseBinding`, `sparseResidency*`, `timelineSemaphore`, `bufferDeviceAddress`, `runtimeDescriptorArray`, `descriptorBinding*`, `imagelessFramebuffer`, `samplerFilterMinmax`, `drawIndirectCount`, `dynamicRendering`, `synchronization2`, `subgroupSizeControl`, `pipelineCreationCacheControl`, `memoryMapPlaced`, `pushDescriptor`, `vertexInputDynamicState`, `nullDescriptor`, `indexTypeUint8`, `vertexAttributeInstanceRateDivisor`, `graphicsPipelineLibrary`, `meshShader`, `taskShader`) | Audits every Vulkan 1.1-1.3 and KHR/EXT feature bit before replay init |

### Sample `peanuts-conformance/2` skeleton

```json
{
  "format": "peanuts-conformance/2",
  "app_version": "core-0.1.2",
  "commit": "b1a76da6d0a9",
  "filter": "",
  "platform": "android",
  "arch": "aarch64",
  "vulkan_impl": "native",
  "device": {
    "model": "SM-S731B",
    "soc": "s5e9945",
    "android_api": 37,
    "gpu_vendor": "0x144d",
    "gpu_renderer": "Samsung Xclipse 940",
    "driver_name": "Samsung Proprietary",
    "driver_version": "25.3.3",
    "driver_id": 21,
    "selected_backend": "XclipseRadv",
    "memory_strategy": "ShadowBufferPool",
    "ram_total_mb": 7204,
    "ram_available_start_mb": 2910,
    "thermal_status_start": "none",
    "refresh_hz": 120.00
  },
  "simulation": {
    "force_shadow": false,
    "force_bcn_fallback": false,
    "force_no_null_desc": false,
    "bcn_fallback_active": true
  },
  "driver_profile": {
    "format": "peanuts-hal-probe/1",
    "vulkan_tier": "1.3+",
    "memory": { "placed_advertised": false, "placed_usable": false, "fd_alias_usable": false },
    "formats": { "scaled_vertex_missing_count": 0, "requires_scaled_vertex_convert": false }
  },
  "summary": {
    "passed": 9,
    "passed_fallback": 2,
    "failed": 0,
    "skipped": 0,
    "duration_sec": 3.408
  },
  "perf_micro_soak": {
    "fps_avg": 254.20,
    "cpu_frame_ms": 1.927,
    "gpu_frame_ms": 3.934,
    "power_w_avg": 0.000,
    "temp_delta_c": 0.00,
    "rss_delta_mb": -0.012
  },
  "results": [
    {
      "id": "hal.probe",
      "version": 1,
      "category": "hal",
      "status": "PASS",
      "path": "native",
      "simulated": false,
      "ms": 12.40,
      "rss_peak_mb": 42.10,
      "mem_available_end_mb": 2908,
      "detail": "backend=XclipseRadv memory_strategy=ShadowBufferPool"
    },
    {
      "id": "rg.coalesce",
      "version": 1,
      "category": "rendergraph",
      "status": "PASS-FALLBACK",
      "path": "shadow",
      "simulated": false,
      "ms": 8.95,
      "rss_peak_mb": 58.20,
      "mem_available_end_mb": 2896,
      "detail": "4 draws + 3 barriers -> rp=1 bar_full=0 bar_scoped=0 bar_kept=3",
      "rp_delta": 1,
      "bar_full_delta": 0,
      "bar_scoped_delta": 0,
      "bar_kept_delta": 3
    }
  ]
}
```

## Per-scenario specification (`SCENARIOS`)

| # | Scenario ID | Version | Category | Pass Threshold / Primary Check |
|---|---|---|---|---|
| 1 | `hal.probe` | `1` | `hal` | `nxhost_vk_hal_probe() == 0`; emits valid `peanuts-hal-probe/1` JSON (`<= 131072 B`) |
| 2 | `hal.adaptive` | `1` | `hal` | Valid tier/budgets, 7-bit `bcn_native_mask` parity, 6-step thermal/RAM hysteresis pass |
| 3 | `mem.alias` | `1` | `memory` | Bit-exact `OP_COPY_B2B` (`0x5eed0000^i`) + `OP_CLEAR_BUF` (`0xc0ffee42`) + CPU rewrite round-trip |
| 4 | `mem.leak_10k` | `1` | `memory` | 10,000 cycles after 200 warmup: `placed_delta == 0` and `rss_delta <= 4.0 MiB` |
| 5 | `tex.rgba_bcn` | `1` | `textures` | `RGBA8` checkerboard draw `diff <= 1`; `BC1` solid white draw `max_diff <= 2/255` |
| 6 | `tex.rt_linger` | `1` | `textures` | 200 RT cycles (8 slots): readback `diff <= 1`, `rss_delta <= 8.0 MiB` |
| 7 | `rg.coalesce` | `1` | `rendergraph` | 4 draws + 3 barriers: pixel exact, `rp_delta == 1`, `bar_kept_delta == 3` (`DM_VK_BAR_KEEP=1`) |
| 8 | `perf.soak` | `1` | `perf` | 1,000 draws/frame >= `3.0 s` & `30` frames: no timeout, `slope_rss <= 2.0 MiB`, `rss_delta <= 12.0 MiB` |
| 9 | `fg.chain_smoke` | `1` | `perf` | Native + dummy fallback, `1 <= slabs <= 8`, `pcache_hits == 22/22`, `slope <= 2.0`, `rss_delta <= 12.0 MiB` |
| 10 | `gfx.clear.readback` | `1` | `textures` | Full `RGBA8` clear red + `64,64,128,128` scissored white clear: readback `full_px_diff <= 1`, `scissor_px_diff <= 1`, `readback_ok == 1` |
| 11 | `tex.bcn_copy` | `1` | `textures` | Buffer -> texture copies into block-linear BC1/BC3 (row stride, 8x8 part, GPU-copied and GPU-written sources, 4x4 into a 2x2 mip on the software path, BC3): 7 drawn texels `bcn_copy_max_diff <= 1`; `mirror_ok == 1` (first block in the block-linear storage) where the pool is placed; `slow_path_waits` informational. `new = true` in `scenarios.toml` |
| 12 | `hal.watchdog` | `1` | `hal` | Stall watchdog at a test threshold of 300 ms / 50 ms checks: an injected stall in `vkQueueSubmit`, `vkWaitSemaphores`, `vkWaitForFences` and a game thread's fence wait is named, `wd_named == 4`, `wd_max_age_ms <= 450`. `new = true` |
| 13 | `tex.layers` | `1` | `textures` | One draw of 32 instances fills the 32 planes of a 32x32x32 `RGBA8` table, each through `gl_Layer` of the vertex shader: every texel of every plane read back, `bad_count == 0`. `new` |
| 14 | `queue.waits` | `1` | `queues` | Waits between logical queues through the replay worker, every consumer submitted before its producer: every copied word right and no park released early, `bad_count == 0`. `new` |
| 15 | `buf.fill` | `1` | `memory` | A game's buffer clears, 11 sizes at 12 places of 1 MiB: every word of a clear arrives and none beside it changes, `bad_count == 0`. Red on Qualcomm's driver (Adreno 740, 0x802a4035) without `DM_VK_FILL_SPLIT`: it drops a fill under 64 KiB that begins at a multiple of 64 KiB. `new` |
| 16 | `tex.lone_rt` | `1` | `textures` | 12 passes each into one 512x288 R11G11B10F, RGBA32F and RG8 image without a depth buffer: every texel as the shader wrote it, `bad_count == 0`. Arm's driver (Mali-G615, r44p1) can fail it with `DM_VK_SCRATCH_DEPTH=0`; it does so now and then, so one green run proves little. `new` |
| 17 | `gfx.depth_equal` | `1` | `pipelines` | 400 triangles drawn by one vertex shader and again by another that makes the same positions beside outputs of its own, with the depth test on `EQUAL`: no covered texel left out in 12 passes, `bad_count == 0`. For drivers that fuse the multiplies and adds of the two differently (`DM_VK_PRECISE_POS=0` turns the correction off). `new` |
| 18 | `pipe.bake_once` | `1` | `pipelines` | One BC3 512x512 render target drawn once through its 128x128 `RGBA32UI` shadow with a cold pipeline, then read in a later submission: the check forces two background pipeline threads for its own duration (`workers::force_async`, no `DM_VK_PSO_ASYNC` or env row needed), 16384 blocks as the shader wrote them, `bad_count == 0`, `cold_miss == 1` (`cold_miss == 0` is `SKIP`, and so is a device that holds BC3 as decoded texels, such as `--sim-mali` or a GPU without BCn: the copy-back cannot return blocks there, see the open item in `validation/mali.md`); on the desktop lane a `SKIP` is `NEW-FAIL` (`did not run`), while on the device judge it is a silent `SKIP` with exit 0, so a device where async never engages passes quietly. `new` |
| 19 | `tex.bc5_keep` | `1` | `textures` | A 256x256 BC5 texture of 4 levels and 2 layers, held as ASTC 4x4, gets its blocks by GPU copies, then a 2x2 copy that ASTC cannot take makes it an R8G8 image: R and G of every texel within 4 of the same blocks decoded from memory, `bad_count == 0`. `SKIP` where BC5 is sampled as it is, and where no ASTC image was replaced (`DM_VK_BCN_ASTC=0`); `--sim-mali` runs it on a GPU with BCn. Red on SwiftShader, which reads zeros from an ASTC image in a compute shader until something else has read the image. `new` |

### Detailed execution and diagnostic semantics

1. **`hal.probe` (`hal.rs` `probe`)**: Calls `nxhost_vk_hal_probe`. Passes when `rc == 0` and extracts `selected_backend` and `memory_strategy`. That strategy is the probe's, from before `vka_init()`: the device's own probes there (the AHardwareBuffer alias on Mali's system driver) can change it, so `hal.adaptive`'s detail and the report's `device.memory_strategy` give the one in use. Failure indicates missing `libvulkan.so`, instance/device creation failure, or JSON truncation (`> 131072` bytes).
2. **`hal.adaptive` (`hal.rs` `adaptive`)**: Initializes `vka_init()`, validates `vka_hal_device_tier()`, checks non-zero `tex_cache_budget_mb` / `staging_budget_mb` / `packer_recommended_workers` / `packer_mem_budget_mb`, verifies all 7 bits of `vka_hal_bcn_mask()` against `vka_hal_bcn_needs_fallback()` (`0x42..0x4D`) plus `NVN_FORMAT_RGBA8 == 0`, and runs a 6-step `vka_hal_adapt_step()` state machine (`Cool` -> `Warm` `85%` -> `Hot + Tight` `65%` -> `Critical` pause -> `82.5 C` hysteresis hold -> 3-tick `Cool` step-down). Its detail ends with `timeline_timeout`, the driver's own answer to a semaphore wait that runs into its timeout with nothing submitted: `2` is right, `-4` is a driver that calls it a lost device ([rendering.md](../../reference/rendering.md#arms-mali-driver-calls-a-waits-timeout-a-lost-device)), `1` where it was not asked; it does not fail the scenario. Failure isolates HAL FFI or adaptive hysteresis regressions.
3. **`mem.alias` (`memory.rs` `alias`)**: Maps a `16 MiB` guest pool via `Pool`, enforces that `placed` or `fd_alias` devices actually succeed `vka_addr()`, runs `OP_COPY_B2B` (`0x5eed0000 ^ i`), `OP_CLEAR_BUF` (`0xc0ffee42`), and `OP_COPY_B2B` readback, waits up to `2 s` (`mtl_wait`), then writes new CPU patterns (`0x12345600 + i`) into the same guest memory and re-copies to verify post-GPU-use write-protect re-arming. Last, the CPU writes a page of which the GPU clears the upper half in the same submission: the GPU's copy of the page and the game's have both halves right (a red line says which one is not; the second pass is reported failed). Failure exposes broken `ShadowBufferPool` dirty-page tracking or broken FD/placed aliasing.
4. **`mem.leak_10k` (`memory.rs` `leak`)**: Runs 200 warmup cycles (`64 KiB` pool add, `64x64` `RGBA8` `tex_t` init/release, pool del), waits for file-backed RSS to hold within `64 KiB` for `200 ms` (at most `1.5 s`: Mali's driver can page `~11.7 MiB` of its code in right after the warmup's last finish, which raced the snapshot), snapshots `vka_mem_placed_bytes` and `conf_rss_mb()`, then executes `10,000` cycles (`mtl_finish()` every `1,000` iterations). Fails if `placed1 > placed0` or `rss_delta > 4.0 MiB`.
5. **`tex.rgba_bcn` (`textures.rs` `rgba_and_bcn`)**:
   - **RGBA8 stage**: Uploads a `64x64` checkerboard texture, draws a tinted triangle (`CONF_TINT = {1, 0, 1, 1}`) into a `64x64` RT cleared to `{0.1, 0.2, 0.3, 1.0}`, and checks the `OP_COPY_T2B` readbacks through `pn_gfx_clear_readback_check` (`bg_diff <= 1`, `tri_diff <= 1`).
   - **BCn stage**: Checks all 7 BCn families (`0x42`, `0x43`, `0x44`, `0x49`, `0x4B`, `0x50`, `0x4D`), then draws a `16x16` solid-white `BC1_RGBA_UNORM` (`0x42`) texture and verifies `max_diff <= 2/255` (`0/255` on Rust software decode). Returns `SKIP` if `bcn_ok == 0` or `BC1` cannot resolve.
6. **`tex.rt_linger` (`textures.rs` `targets_come_and_go`)**: Cycles `200` iterations across 8 slots concurrent render-target pairs (`192x192` / `256x256` alternating extents), verifying `OP_COPY_T2B` colors (`max_diff <= 1`) every 25th iteration and draining all slots. Fails on color corruption, fence timeout, or `rss_delta > 8.0 MiB` (catches lingering texture UAF and allocator leaks).
7. **`rg.coalesce` (`passes.rs` `coalesce`)**: Records 4 textured triangle draws separated by 3 `OP_BARRIER` (`0x1fff`) commands into a `256x256` RT and reads `vka_rp_stats(&rp, &bf, &bs, &bk)`. Fails if readback pixel `!= want`, `rp_delta != 1` (accidental RenderPass split), or (`DM_VK_BAR_KEEP=1` and `bar_kept_delta != 3`).
8. **`perf.soak` (`passes.rs` `soak`)**: Runs `WARMUP_FRAMES = 32` followed by a sustained `1,000`-draw-call/frame single-RenderPass loop (`>= 3.0 s` and `>= 30` frames by default, tunable via `DM_CONF_SOAK_SEC` and `DM_CONF_SOAK_FRAMES`). Samples power every `200 ms`, midpoint RSS (`rss_mid`) at `50%` duration, and CPU/GPU thermal zones, failing on GPU timeout, `slope_rss > 2.0 MiB`, or `rss_delta > 12.0 MiB`. If the second half grew by more than `2.0 MiB`, it takes what it saw as warm-up and measures again, up to 8 times: the first 10,000 frames or so fill what the replay and the driver keep (`15 MiB` with Qualcomm's driver), and a fast phone is still in them after three seconds.
9. **`fg.chain_smoke` (`frame_generation.rs` `smoke`)**: Skips cleanly if `NX_LSFG` is disabled or the GPU lacks `shaderFloat16`, storage extended formats, or `R8`/`RGBA8`/`RGBA16F` storage + linear filtering. Otherwise exercises the native `nullDescriptor` path (when available), forces the 1x1 dummy descriptor fallback (`lsfg_chain_set_force_dummy(1)`), and runs `22` consecutive alternating extent rebuilds (`64x64` <-> `96x54`), verifying `22/22` `VkPipelineCache` hits and bounded RSS.
10. **`gfx.clear.readback` (`textures.rs` `clears`)**: Records a `1280x720` `RGBA8` target clear to red, then a `64,64,128,128` scissored clear to white, copies texels `(1200,650)` and `(100,100)` to a readback buffer and waits up to `2 s` (`mtl_wait`). Compares the texels with `rgba8_of` expected values through `pn_gfx_clear_readback_check` (per-channel tolerance `<= 1`), emitting `full_px_diff`, `scissor_px_diff` and `readback_ok` only when the fence completes. Every host build links `rt-gpu-hal`; `tex.rgba_bcn` and `tex.rt_linger` compare their two RGBA8 texels through the same check.
11. **`queue.waits` (`memory.rs` `queue_waits`)**: Submits command lists with `OP_WAIT_EVENT` and `OP_SIGNAL_EVENT` on three logical queues, as a game does (`crates/rt-vk-backend/src/diag/conf_submit.rs`): 25 rounds with 8 waiting submissions in each of 4 orders (parked whole, cut at the wait, a chain over three queues, `GEQUAL_WRAP` over the end of 32 bits), then 12 waits the CPU ends and 3 nobody ends. A replay in the order of submission copies the round before's value. The scheduler's own counts are read too, because a wait that is given up after all producers were replayed reads right as well: a pass shows that queues were parked and none of the orders needed an early release (a CPU wait, the 200 ms park time). The detail says how many waits for the CPU the GPU took (gates). `DM_VK_EVENT_WAIT=0` must fail in the first round, `DM_VK_EVENT_LOG=4000` logs every park, release and gate. `SKIP` without the replay worker (`DM_VK_WORKER=0`).
    - **What `chain` found:** with the shadow pool (`DM_VK_FORCE_SHADOW=1`, phones without placed memory or an exported alias) the middle queue's result did not reach the game's memory. It was handed over without a timeline signal, while a lower fence was still parked, and the copy back (`vka_shadow_sync_post`) of the next signal went only up to that submission's own fence. It goes up to the signal now. The two are the same where nothing is parked. No game is known to have shown it.

## Four-SoC hardware verification matrix (`core-0.1.2`)

All runs below were executed on `core-0.1.2` (`b1a76da6d0a9`) with zero skipped or relaxed assertions:

| Device / SoC / GPU / API | Mode | Suite Status | Backend & Memory | Key Verified Telemetry |
|---|---|---|---|---|
| AYN Thor (`QCS8550`, Adreno 740, API 33) | Standard | `9/9 PASS` | `QualcommStock` / `ExportedAlias` | `3.642 s`, `334.34 FPS`, CPU `1.975 ms`, GPU `2.991 ms`, `0.574 W`, `bcn_mask=0x7f`, `rss_delta=+1.461 MiB` |
| AYN Thor (`QCS8550`, Adreno 740, API 33) | Simulated Mali | `9/9 PASS` | `ShadowBufferPool` | `3.391 s`, `333.33 FPS`, CPU `2.019 ms`, GPU `3.000 ms`, `bcn_mask=0x00`, `rss_delta=+0.086 MiB`, `22/22` pcache hits (`0.00 MiB`) |
| Samsung Galaxy S24 FE (`SM-S731B`, Exynos 2400 `s5e9945`, Xclipse 940, SPAL `25.3.3` driver_id `21`, API 37, `7204 MB`) | Standard | `9/9 PASS` | `XclipseRadv` / `ShadowBufferPool` | `3.408 s`, `254.20 FPS`, `1.927 / 3.934 ms`, `tier=mid`, `bcn_mask=0x07`, `tex_cache=512MB`, `rss_delta=-0.012 MiB` |
| Samsung Galaxy S24 FE (`SM-S731B`, SPAL `25.3.3`, API 37) | Simulated Mali | `9/9 PASS` | `ShadowBufferPool` | `3.407 s`, `248.71 FPS`, `bcn_mask=0x00`, `rss_delta=+0.172 MiB` |
| Poco F6 (`Xiaomi 24069PC21G`, `SM8635`, Adreno 735, API 34, `11321 MB`) | Standard | `9/9 PASS` | `QualcommStock` / `ExportedAlias` | `3.592 s`, `254.06 FPS`, `bcn_mask=0x7f`, `tier=high`, `tex_cache=1024MB`, `rss_delta=-0.172 MiB` |
| Poco F6 (`SM8635`, Adreno 735, API 34) | Simulated Mali | `9/9 PASS` | `ShadowBufferPool` | `3.578 s`, `246.22 FPS`, `rss_delta=+0.020 MiB` |
| Infinix Note 60 Pro (`INFINIX X6878`, `SM7635`, Adreno 810, API 36, `7391 MB`, `thermal_status_start=moderate`) | Standard | `9/9 PASS` | `QualcommStock` / `ExportedAlias` | `4.049 s`, `368.04 FPS`, `1.450 / 2.717 ms`, `bcn_mask=0x7f`, `tier=mid`, `tex_cache=512MB`, `quirks=0x2a`, `scaled_vertex_missing_count=0` |
| Infinix Note 60 Pro (`SM7635`, Adreno 810, API 36) | Simulated Mali | `9/9 PASS` | `ShadowBufferPool` | `3.651 s`, `111.07 FPS`, `bcn_mask=0x00`, `rss_delta=+0.262 MiB` |

Commercial gameplay confirmation on Samsung Galaxy S24 FE (`SM-S731B`, *Batman: Arkham Asylum*):

- **SPAL `25.3.3`**: `0 [RED]` lines, `bcn=partial (mask=0x7)`, `ShadowBufferPool`, `30.2 to 58.9 FPS` (overlay `32 FPS`, `31.5 ms`, `15.4 ms` GPU, `2.9 W`, `0.8 GB` game RAM), `243 MiB` images (`652`), eliminating earlier `116+ ms` stalls and `>1.5 GiB` bloat.
- **Mesa RADV 27.0**: `0 [RED]` lines, `skipped host-event probe on Mesa RADV`, `PlacedMap`, `bcn=native (mask=0x7f)`, `26.3 to 59.7 FPS`, `249 MiB` images (`653`).

Real ARM Mali (`MaliStock`, `MaliPanVk`) and PowerVR devices should match the Simulated Mali pass profile and gain full playability without stalls or OOM bloat, pending community `conformance-report.json` submissions and gameplay logs.

## Failure diagnosis playbook

When a conformance scenario fails or degrades, the scenario ID and `detail` string isolate the exact engine subsystem:

| Failing Scenario | Diagnostic `detail` Clues | Engine Subsystem & Investigation Path |
|---|---|---|
| `hal.probe` | `no Vulkan library`, `vkCreateInstance`, `truncated` | `rt-vk-backend diag/host/readiness.rs`: driver loader failure, missing Vulkan ICD, or oversized extension list (`> 131072` B) |
| `hal.adaptive` | `bcn_mask mismatch`, `adapt step* failed` | `crates/rt-gpu-hal` (`hal.rs`, `adaptive.rs`) and `vka_hal.c`: FFI struct layout or hysteresis regression |
| `mem.alias` | `vka_addr failed`, `ok1/m1/ok2/m2` mismatch | `crates/rt-vk-backend/src/memory/shadow.rs` (`ShadowBufferPool`), `crates/rt-memory/src/dirty/host.rs` write-protect re-arming, or `vka_mem.c` FD/placed alias |
| `mem.leak_10k` | `placed_delta > 0` or `rss_delta > 4.0 MiB` | `vka_mem.c` / `vka_tex.c`: leaked pool registration or Vulkan memory allocation per `tex_t` lifecycle |
| `tex.rgba_bcn` | `rgba8 failed`, `BC1 draw failed`, `diff > 2` | `vka_tex.c` format table or `crates/rt-texture/src/bcn.rs` software decoder / staging upload |
| `tex.rt_linger` | `bad > 0` or `rss_delta > 8.0 MiB` | `vka_tex.c` texture lingering / `mtl_tex_release` deferred destruction or alias reclamation |
| `rg.coalesce` | `rp > 1` or `bar_kept != 3` | `vka_draw.c` / `vka_exec.c`: accidental RenderPass split or dropped `DM_VK_BAR_KEEP` optimization |
| `perf.soak` | `timed_out=1`, `slope_rss > 2.0 MiB`, `rss_delta > 12.0 MiB` | `vka_dev.c` queue submission hang, per-frame descriptor/buffer leak, or GPU thermal stall |
| `fg.chain_smoke` | `dummy=0`, `slabs > 8`, `pcache_hits < 22/22` | `lsfg_chain.c`: broken 1x1 dummy descriptor fallback, `lslab` pool overflow, or `g_pcache` eviction |
| `gfx.clear.readback` | `full_px_diff > 1`, `scissor_px_diff > 1`, `readback_ok == 0`, `fence=timed out` | `crates/rt-vk-backend/src/exec/clears.rs` (`color`, `outside`, `scissored`) or `crates/rt-gpu-hal/src/clear_readback.rs` RGBA8 comparator |

## Contributor and community test workflow

### Running via Android APK (`dev.peanuts.android.conformance`)

1. Install `peanuts-native-conformance.apk` from CI artifacts or build locally via `./gradlew apk -PnxApp=conformance ...`.
2. Open **Peanuts Conformance**, review the pre-captured `peanuts-hal-probe/1` summary (`GPU`, `Backend`, `Memory`), and tap **Run Conformance Suite** (Standard Mode).
3. Optionally toggle **Simulated Mali Mode** and re-run to verify `ShadowBufferPool`, Rust BCn decoding, and 1x1 dummy descriptor fallback paths.
4. Tap **Share conformance-report.json** to export the privacy-safe report.

### Running headless over ADB (`nxconformance`)

Push `nxconformance` alongside `libnxhost.so` to `/data/local/tmp/` and invoke individual scenarios or the full suite:

```sh
LD_LIBRARY_PATH=/data/local/tmp /data/local/tmp/nxconformance --out /data/local/tmp/conformance-report.json
LD_LIBRARY_PATH=/data/local/tmp /data/local/tmp/nxconformance --filter fg.chain_smoke
DM_VK_FORCE_SHADOW=1 DM_VK_FORCE_BCN_FALLBACK=1 DM_VK_FORCE_NO_NULL_DESC=1 \
  LD_LIBRARY_PATH=/data/local/tmp /data/local/tmp/nxconformance --out /data/local/tmp/sim-mali.json
```

### C-to-Rust behavioral parity workflow

Every incremental subsystem cutover from `engine/gfx/vk_android/` into `crates/rt-*` uses the Conformance Suite as a deterministic behavioral parity gate:

1. **Baseline capture**: Run all matching scenarios (`hal.*`, `mem.*`, `tex.*`, `rg.*`, `fg.chain_smoke`, `gfx.clear.readback`) on the build before the cutover in both Standard Mode and Simulated Mali Mode.
2. **Rust bridge validation**: Build with the subsystem moved into its `crates/rt-*` crate (the four `PN_RT_*_LIB` libraries are required by every host build) and re-run the identical scenario suite over `nxconformance` and `ConformanceActivity`.
3. **Zero-regression threshold**: Verify `0` failed scenarios, `0` memory leaks across `mem.leak_10k` (`rss_delta <= 4.0 MiB`) and `tex.rt_linger` (`rss_delta <= 8.0 MiB`), `pcache_hits == 22/22` in `fg.chain_smoke`, and no regression in `perf.soak` frame times.
4. **Tier-4 confirmation**: Attach the `peanuts-conformance/2` JSON report alongside `device_smoke.py` commercial gameplay telemetry before landing runtime core PRs.

### CI and release verification integration

The Standalone Conformance Suite connects directly into Peanuts Native's multi-tier verification workflows:

- **`.github/workflows/conformance-apk.yml`**: Builds `dev.peanuts.android.conformance` (`peanuts-native-conformance.apk`) on every qualifying push/PR, runs `scripts/check-apk-holes.py` and `aapt2` manifest checks, and publishes downloadable CI artifacts.
- **`.github/workflows/release-preview.yml`**: Generates tagged Conformance preview APKs alongside verified `SHA256SUMS.txt` bundles.
- **`.github/workflows/rust-core.yml`**: Guards the underlying Rust crates (`cargo test --locked`, `cargo clippy -D warnings`), while runtime GPU PRs attach `peanuts-conformance/2` JSON reports from both Standard Mode and Simulated Mali Mode alongside Tier-4 real-game smoke telemetry (`device_smoke.py`).

See [TESTING.md](../android/TESTING.md), [gpu-hal.md](gpu-hal.md), [frame-generation.md](frame-generation.md), and [README.md](README.md) for broader CI gates and architecture guardrails.

## Authorship and credits

The Standalone Conformance Suite (`rt-vk-backend diag/host/conformance.rs`, `nxconformance`, `ConformanceActivity.java`, `peanuts-conformance/2`, and `peanuts-hal-probe/1`) was designed and built by [davdxpx](https://github.com/davdxpx) (**Co-Lead & Chief Architect**), extending foundational readiness and Vulkan test harnesses by [igawa6](https://github.com/igawa6).
