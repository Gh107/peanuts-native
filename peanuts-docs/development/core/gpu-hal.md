# Multi-GPU Hardware Abstraction Layer (`crates/rt-gpu-hal`)

`crates/rt-gpu-hal` isolates GPU vendor classification, Vulkan capability probing, guest memory-aliasing strategy selection, driver quirk flags, per-format block-compression routing, RAM-tier cache budgets, live thermal and memory adaptation, and software BC1 to BC7 texture decoding behind [engine/include/pn_gpu_hal.h](../../../engine/include/pn_gpu_hal.h). The C replay layer bridges into this crate through `engine/gfx/vk_android/vka_hal.c`, `vka_dev.c`, `vka_tex.c`, `rt-texture texlimit.rs`, and `rt-vk-backend diag/host/perf`.

```text
  Vulkan Physical Device + /proc/meminfo
                    |
                    v
  +-------------------------------------------------------------------+
  |  vka_dev.c capability probe -> PnHalProbeInput                    |
  |  (driver_id, vendor_id, placed, fd_alias, bcn_native_mask[0..6],  |
  |   scaled_vertex_missing, D24S8, push size, subgroup, RAM)         |
  +---------------------------------+---------------------------------+
                                    |  pn_hal_evaluate()
                                    v
  +-------------------------------------------------------------------+
  |  crates/rt-gpu-hal -> PnHalProfile (vka_hal.c atomic snapshot)    |
  |  - PnGpuBackend (TurnipAdreno | QualcommStock | MaliStock |       |
  |                  MaliPanVk | XclipseRadv | GenericFallback)       |
  |  - PnMemStrategy + PN_QUIRK_* bitmask + PnDeviceTier budgets      |
  |  - PnLsfgDefaults (flow %, mult, dummy view, async compute)       |
  +--------+------------------------+------------------------+--------+
           |                        |                        |
           v                        v                        v
  Memory Aliasing           Texture Pipeline          Runtime & Thermal
  - PlacedMap               - Hardware BCn bits       - rt-texture texlimit.rs cap
  - ExportedAlias           - rt-texture BCn decode   - pn_hal_adapt_step
  - ShadowBufferPool          for missing formats       (5s rt-vk-backend diag/host/perf tick)
    (rt-vk-backend's
     memory/shadow.rs)
```

## Design rationale and legacy failure modes

Prior to `crates/rt-gpu-hal`, Vulkan replay code in `engine/gfx/vk_android/` assumed Mesa Turnip on Qualcomm Adreno everywhere: `VK_EXT_map_memory_placed` for zero-copy guest pool mapping, full hardware BC1 through BC7 sampling, `VK_EXT_robustness2` `nullDescriptor`, `USCALED`/`SSCALED` vertex attribute formats, and unthrottled host-event timeline probes. Whenever a driver workaround entered shared C code, it risked slowing Turnip fast paths or leaving other GPU vendors broken:

- **Non-UMA and non-placed driver stalls**: Proprietary ARM Mali, Samsung Xclipse SPAL, and drivers without `VK_EXT_map_memory_placed` or `fd_alias` must detect guest writes without shared GPU virtual mappings. Full-slab `memcmp` scans caused `116+ ms` per-frame CPU stalls on Samsung SPAL and ARM Mali drivers.
- **All-or-nothing BCn gating**: Checking only `VkPhysicalDeviceFeatures.textureCompressionBC` treats partial hardware support as zero support. Samsung Xclipse 940 SPAL (`25.3.3`) reports `textureCompressionBC = false` because `BC4` through `BC7` are absent, even though `BC1` through `BC3` (`mask = 0x07`) work natively in hardware.
- **Hardcoded Qualcomm scaled-vertex assumptions**: Older Qualcomm proprietary drivers (pre-`512.800`, such as Adreno 740 `512.676.53`) omit `USCALED`/`SSCALED` vertex buffer support, whereas newer Adreno 810 drivers expose all six formats natively.
- **Unbounded image cache growth on 6 to 8 GB devices**: Without a RAM-tier ceiling and startup `MemAvailable` clamp, mid-range devices accumulated over `1.5 GiB` of cached textures before `lmkd` pressure or severe stuttering set in.
- **RADV timeline probe delay**: Running a blocking 2-second host-event timeline probe on Mesa RADV (`VK_DRIVER_ID_MESA_RADV`) added startup stalls and false timeout diagnostics even though RADV signals timeline semaphores natively on the GPU.

Centralizing classification and policy evaluation in `crates/rt-gpu-hal` guarantees zero overhead on `TurnipAdreno` while routing fallback strategies cleanly for `QualcommStock`, `MaliStock`, `MaliPanVk`, `XclipseRadv`, and `GenericFallback`.

`vka_hal.c` has a single path: it forwards to the `pn_hal_*` functions and keeps no C copy of the classification, quirk, tier, or adaptive logic. Every host links the Rust core as one static library, `librt_host.a` (`crates/rt-host`, which holds `rt-gpu-hal` and the other runtime crates): `app/host/CMakeLists.txt` stops at configure with a `FATAL_ERROR` when `PN_RT_HOST_LIB` is empty or missing, and `app/build.gradle` always runs `nxRustAndroid` and passes it (`-PnxRust=false` fails the build).

## Backend classification (`PnGpuBackend`)

`pn_hal_classify_backend(driver_id, vendor_id, api_version)` inspects `VkPhysicalDeviceDriverProperties.driverID` first and falls back to `VkPhysicalDeviceProperties.vendorID` when `driverID` is zero or unrecognized:

| Backend (`PnGpuBackend`) | Driver ID / Vendor Match | Default Memory Strategy | `PN_QUIRK_*` Baseline | LSFG Defaults |
|---|---|---|---|---|
| `TurnipAdreno` (`0`) | `VK_DRIVER_ID_MESA_TURNIP` (`18`) | `PlacedMap` | probed capability quirks only | `75%` flow, async compute on |
| `QualcommStock` (`1`) | `VK_DRIVER_ID_QUALCOMM_PROPRIETARY` (`8`) or vendor `0x5143` | `ExportedAlias` or `PlacedMap` | conditional `SCALED_VERTEX_CVT`, plus probed capability quirks | `65%` flow, async compute off |
| `MaliStock` (`2`) | `VK_DRIVER_ID_ARM_PROPRIETARY` (`9`) or vendor `0x13b5` | `ExportedAlias` over AHardwareBuffers (`ahb_alias`) when the startup probe passes, else `ShadowBufferPool`; when native BCn is missing or partial (`bcn_fallback`), the upload's helper threads decode big BCn textures too (`upload_mt_bcn`, `DM_VK_UPLOAD_MT_BCN`) | `NO_IMAGE_ALIASING`, `NO_MIDPASS_SPLIT`, plus probed capability quirks | `50%` flow, async compute off |
| `MaliPanVk` (`3`) | `VK_DRIVER_ID_MESA_PANVK` (`20`) | `PlacedMap` or `ShadowBufferPool` | `NO_MIDPASS_SPLIT`, plus probed capability quirks | `50%` flow, async compute on |
| `XclipseRadv` (`4`) | `VK_DRIVER_ID_SAMSUNG_PROPRIETARY` (`21`) or `VK_DRIVER_ID_MESA_RADV` (`3`) with vendor `0x144d`/`0x1002` | `PlacedMap` (RADV) / `ShadowBufferPool` (SPAL) | probed capability quirks only | `65%` flow, async compute on |
| `GenericFallback` (`5`) | PowerVR and unrecognized Vulkan 1.2+ GPUs | `ShadowBufferPool` | probed quirks only (PowerVR: `NO_IMAGE_ALIASING`, `NO_MIDPASS_SPLIT`) | `50%` flow, async compute off |

`VK_DRIVER_ID_SAMSUNG_PROPRIETARY` (`21`) maps into `XclipseRadv` so both Samsung SPAL (`25.3.3`) and open-source Mesa RADV on Xclipse share the AMD/RDNA-family HAL bucket while receiving distinct per-format BCn masks, memory strategies, and timeline probe handling from capability inputs.

## Capability probing, C99 contract, and `PN_QUIRK_*` bitmask

During device initialization (`vka_dev.c`), the engine constructs a `vka_hal_caps_in_t` struct, populates `PnHalProbeInput`, and invokes `pn_hal_evaluate(&in, &prof)`. In conformance and host unit tests, the same evaluation runs deterministically with optional override flags (`force_shadow`, `force_bcn_fallback`, `force_no_null_desc`).

### `PnHalProbeInput` and `PnHalProfile` contract

```c
typedef struct PnHalProbeInput {
    int32_t  driver_id;
    uint32_t vendor_id;
    uint32_t device_id;
    uint32_t api_version;
    bool     has_placed;
    bool     has_fd_alias;
    bool     has_bcn_native;
    bool     has_null_descriptor;
    bool     force_shadow;
    bool     force_bcn_fallback;
    bool     force_no_null_desc;
    uint8_t  bcn_native_mask;
    bool     bcn_mask_probed;
    uint8_t  scaled_vertex_missing;
    bool     scaled_vertex_probed;
    bool     has_d24_s8;
    bool     has_sampler_minmax;
    bool     has_sparse_binding;
    uint32_t max_push_constants_size;
    uint32_t subgroup_size;
    uint32_t ram_total_mb;
    uint32_t ram_available_mb;
    bool     has_occlusion_query_precise;
} PnHalProbeInput;

typedef struct PnHalProfile {
    PnGpuBackend   backend;
    PnMemStrategy  mem_strategy;
    uint32_t       quirks;
    bool           bcn_native;
    bool           bcn_fallback;
    PnLsfgDefaults lsfg_defaults;
    uint8_t        bcn_native_mask;
    PnDeviceTier   device_tier;
    uint32_t       tex_cache_budget_mb;
    uint32_t       staging_budget_mb;
    uint32_t       packer_recommended_workers;
    uint32_t       packer_mem_budget_mb;
} PnHalProfile;
```

| Struct | Key Fields | Ownership / Purpose |
|---|---|---|
| `PnHalProbeInput` | `driver_id`, `vendor_id`, `device_id`, `api_version`, `has_placed`, `has_fd_alias`, `has_bcn_native`, `has_null_descriptor`, `force_shadow`, `force_bcn_fallback`, `force_no_null_desc`, `bcn_native_mask`, `bcn_mask_probed`, `scaled_vertex_missing`, `scaled_vertex_probed`, `has_d24_s8`, `has_sampler_minmax`, `has_sparse_binding`, `max_push_constants_size`, `subgroup_size`, `ram_total_mb`, `ram_available_mb`, `has_occlusion_query_precise`, `caps_off` | Constructed once in `vka_hal_init_caps()` from Vulkan device probe and `/proc/meminfo` |
| `PnHalProfile` | `backend`, `mem_strategy`, `quirks`, `bcn_native`, `bcn_fallback`, `lsfg_defaults`, `bcn_native_mask`, `device_tier`, `tex_cache_budget_mb`, `staging_budget_mb`, `packer_recommended_workers`, `packer_mem_budget_mb` | Computed by `pn_hal_evaluate()` (`hal.rs`) and published atomically by `vka_hal.c` |
| `PnLsfgDefaults` | `recommended_flow_pct`, `recommended_mult`, `use_dummy_descriptor`, `prefer_async_compute`, `prefer_slab_aliasing`, `prefer_afbc_readonly_layouts` | `recommended_flow_pct` is read by `vka_framegen.c` and `rt-vk-backend diag/host/live.rs` (`vka_hal_recommended_flow_pct`); the other fields have no reader yet (reserved, see below) |

When `vka_hal_init_caps()` logs initialization (`VLOG`), it records the evaluated profile in one deterministic line for device telemetry and bug triage:

```text
hal: backend=XclipseRadv memory=ShadowBufferPool bcn=partial (mask=0x7) tier=1 avail=2840MB budgets=512/64/1536MB workers=2 quirks=0x2a flow=65%
```

### Complete `PN_QUIRK_*` bitmask

| Constant | Bit | Value | Trigger Condition | Runtime Effect |
|---|---|---|---|---|
| `PN_QUIRK_NONE` | - | `0` | Default clean mask | No driver workarounds active |
| `PN_QUIRK_NO_NULL_DESCRIPTOR` | `0` | `1 << 0` | `!has_null_descriptor \|\| force_no_null_desc` | LSFG binds shared 1x1 zeroed dummy `VkImageView` |
| `PN_QUIRK_SLOW_DYNAMIC_PIPELINE` | `1` | `1 << 1` | reserved: never set until the pipeline strategy reads it | (planned: `QualcommStock`, `MaliStock`, `PowerVr`, `GenericFallback`) |
| `PN_QUIRK_HOST_SIGNALED_TIMELINE` | `2` | `1 << 2` | reserved: never set (`vka_dev.c` probes timelines itself) | (planned: `TurnipAdreno`, scheduler) |
| `PN_QUIRK_PREFER_AFBC_READONLY` | `3` | `1 << 3` | reserved: never set until image layouts read it | (planned: every backend, tile-friendly layouts) |
| `PN_QUIRK_NO_NATIVE_BCN` | `4` | `1 << 4` | `effective_bcn_mask != 0x7F` | Routes missing BCn formats to `crates/rt-texture/src/bcn.rs` |
| `PN_QUIRK_NO_PLACED_MEMORY` | `5` | `1 << 5` | `!has_placed` | Prevents placed-map assumptions; routes to `ExportedAlias` or `ShadowBufferPool` |
| `PN_QUIRK_SCALED_VERTEX_CVT` | `6` | `1 << 6` | `scaled_vertex_missing > 0` (or unprobed `QualcommStock`) | Converts `USCALED`/`SSCALED` vertex attributes in shader |
| `PN_QUIRK_PANEL_REFRESH_CAP` | `7` | `1 << 7` | reserved: never set | (planned: pacer ceiling) |
| `PN_QUIRK_NO_D24_S8` | `8` | `1 << 8` | `!has_d24_s8` | Routes `X8_D24_UNORM_PACK32` to `VK_FORMAT_D32_SFLOAT` |
| `PN_QUIRK_SMALL_PUSH_CONSTANTS` | `9` | `1 << 9` | `0 < max_push_constants_size < 256` | Signals constrained push-constant budget |
| `PN_QUIRK_NO_SPARSE_BINDING` | `10` | `1 << 10` | `!has_sparse_binding` | Disables sparse residency expectations |

`PN_QUIRK_NO_OCCLUSION_PRECISE` (bit 14) reports a device without `occlusionQueryPrecise` (occlusion queries give zero or nonzero only); it is a fact bit (for a later pass planner that wants exact counts).

**Driver profiles** (`PnDriverProfile`, `pn_hal_driver_profile`): `vka_dev.c` names a driver build the HAL knows from `driverInfo` in a red log line: `MaliSx2` (driver ID 9, `driverInfo` names `malisx2`: Arm's driver repackaged, loaded as a custom driver) and `PanVkMesa27Devel` (driver ID 20, `Mesa 27.0.0-devel`: one build, git-58f2c55, crashed in `libvulkan_panfrost.so` on the RG406V's Mali-G57 on a Super Mario Bros. Wonder route where Mesa 26.3 and the stock driver ran). No behaviour depends on a profile yet.

A bit is set only where code outside the HAL acts on it (principle: driver decisions only in the HAL). Bits without a reader yet are in `PN_QUIRK_RESERVED_MASK` and `evaluate_hal` clears them; the bits that only report a probed capability (`NO_D24_S8`, `SMALL_PUSH_CONSTANTS`, `NO_SPARSE_BINDING`, `NO_SAMPLER_MINMAX`, `SCALED_VERTEX_CVT`, `NO_OCCLUSION_PRECISE`) are in `PN_QUIRK_FACT_MASK`: they appear in the `hal:` log line and in conformance, and the code that depends on the capability reads its own probe. `scripts/check_driver_branches.py` fails when a set bit has no reader or a reserved bit gains one; the LSFG profile flags `use_dummy_descriptor`, `prefer_async_compute`, `prefer_slab_aliasing`, `prefer_afbc_readonly_layouts` and `recommended_mult` have no reader yet and are listed as reserved there.

**Capabilities counted as missing** (`DM_VK_CAPS_OFF`, `caps_off.rs`): to tell a driver's fault from the replay's own
stand-in path, a device that has a capability can take the path of one that lacks it. `vka_hal_init_caps()` passes the
switch's names to `pn_hal_caps_off`, which clears the device's `null_desc`, `divisor`, `dual_src` and `logic_op` flags
it names, counts the device as one whose vertex shaders select no layer for `shader_layer`, and returns `PN_CAP_OFF_*` bits; `evaluate_hal` takes them as `caps_off`, counts `nullDescriptor` as missing and
adds `PN_QUIRK_NO_IMAGE_ALIASING` for `image_alias`. The backend stays the device's own. It is read once, at start, and
the log names what it turned off (the `draw path` line before it still shows the device's own flags). The RG406V's Mali
system driver lacks all six (its `draw path` line in job `20261218-094917-2566039-hal-mvdk-bcn2`: null descriptors,
instance divisors, logic op and dual source no; image aliasing is a `MaliStock` quirk; `shaderOutputLayer` 0 in its `vkjson`), so `DM_VK_CAPS_OFF=all` on the
Thor replays a capture with its stand-ins (`tools/android_replay.py --env DM_VK_CAPS_OFF=all`). What it does not
reproduce: the device still enables those features at `vkCreateDevice`, pipelines from the prewarm and hot lists keep
their recorded keys, the other quirks and defaults of `MaliStock` stay off, and Mali also lacks push descriptors and
vertex input dynamic state, which the switch does not cover.

### Atomic snapshot and lock-free hot-path queries (`vka_hal.c`)

Once `vka_hal_init_caps()` completes evaluation, `evaluate_and_store()` publishes all hot-path scalars into C11 atomics (`memory_order_release`) so draw, texture, and frame-generation threads read HAL state with `memory_order_acquire` and zero mutex contention:

- `vka_hal_backend()` / `vka_hal_backend_name()`
- `vka_hal_mem_strategy()` / `vka_hal_mem_name()`
- `vka_hal_quirks()`, `vka_hal_bcn_native()`, `vka_hal_bcn_fallback()`, `vka_hal_bcn_mask()`
- `vka_hal_bcn_needs_fallback(int nvn_format)`
- `vka_hal_device_tier()`, `vka_hal_tex_cache_cap_bytes(mem_avail_bytes, pressed)`
- `vka_hal_reapply_overrides(force_shadow, force_bcn_fallback)` for runtime conformance mode switching without re-creating `VkDevice`

### Per-backend switch defaults (`PnBackendDefaults`, `defaults.rs`)

Switches whose unset value depends on the driver read a typed field of `PnBackendDefaults` instead of testing the driver ID at their call site. `vka_dev.c` calls `vka_hal_defaults_init()` as soon as the driver's properties are known (before the first such switch), and every reader goes through `vka_hal_defaults()`. A set switch (game option, `env.txt`, profile) still wins at the call site.

| Field | Switch | Default |
|---|---|---|
| `subgroup_pin`, `img_decl` | `DM_VK_SUBGROUP_PIN`, `DM_VK_IMG_DECL` | on, off on `QualcommStock` |
| `subgroup_gs` | `DM_VK_SUBGROUP_GS` | on, off on `TurnipAdreno` |
| `shuffle_lds`, `quad_shfl`, `cs_warm`, `oq_sysmem`, `fsr3_wave`, `zshare_big_color` | `DM_VK_SHUFFLE_LDS`, `DM_VK_QUAD_SHFL`, `DM_VK_CS_WARM`, `DM_VK_OQ_SYSMEM=1`, `DM_VK_FSR3_WAVE`, `DM_VK_ZSHARE_MAX_MB` (no colour cap) | on `TurnipAdreno` only |
| `ds_clear_pass` | `DM_VK_DS_CLEAR_PASS` | `1` (a pass with `vkCmdClearAttachments`) on `TurnipAdreno`, `2` (a pass whose load op clears) on `QualcommStock` from driver 512.800 on (an older one may skip a pass without a command), `0` (an image clear) elsewhere |
| `d16_depth_split`, `turnip_debug_env` | (a depth-only `D16` pass ends after the profile's `depth_split_after` pixel shader, `games/README.md`; `TU_DEBUG` / `IR3_SHADER_DEBUG` logged) | on `TurnipAdreno` only |
| `present_queue` | `DM_VK_PRESENT_QUEUE` (`present_queue.rs`: which queue, and the device made without it when the driver refuses) | on `TurnipAdreno`, off elsewhere |
| `present_gate_wait_ms` | `DM_VK_PRESENT_GATE_WAIT` | 30 on `TurnipAdreno`, 0 elsewhere |
| `d16_array_uncompressed` | (a sampled D16 array is made without UBWC, `d16_array_no_compression`) | `TurnipAdreno` on an Adreno 740 |
| `scratch_depth` | `DM_VK_SCRATCH_DEPTH` (`texture/scratch.rs`: a depth buffer of the pass's size that nothing uses, for passes into R11G11B10F, RGBA32F, R16F or R8G8 images only, without one) | on with Arm's driver (`MaliStock`), off elsewhere |
| `rgba8ui_uncompressed` | `DM_VK_RGBA8UI_PLAIN` (live; an `R8G8B8A8_UINT` image is made without UBWC, `rgba8ui_no_compression`) | `TurnipAdreno` on an Adreno 735 or 750 |
| `terrain_normal_centroid` | (PR #164 variant) | `TurnipAdreno` on an Adreno 740 |
| `one_lane_profile`, `gs_fill`, `mesh_through_compute`, `mesh_prepass_skip`, `scaled_formats_missing` | `DM_VK_ONE_LANE`, `DM_VK_GS_FILL`, `DM_VK_MESH`, `DM_VK_MESH_PREPASS_SKIP`, the `DM_VK_VIN_SCALED_CVT` log rule | on `QualcommStock` only |
| `pso_single_slot` | `DM_VK_PSO_SLOTS` (one slot) | on `TurnipAdreno`, `MaliStock` and `QualcommStock` |
| `chunk_pass_default` | `DM_VK_CHUNK_PASS` | 150 on `QualcommStock` (`PN_QCOM_CHUNK_PASS_DRAWS`), 0 there on the Adreno 810; 0 on `MaliStock`, `MaliPanVk` and `PowerVr`; 600 elsewhere |
| `compile_lock` | (`DM_VK_PSO_SLOTS` of 2 or more turns it off) | on with Arm's proprietary driver of the r49 line and with Samsung's own driver (not RADV) only |
| `parts_unsure` | (`DM_VK_PSO_PREP=2` turns it off) | on with Samsung's own driver only: the preparing step looks after 16 programs whether the driver keeps their parts, and ends if not |
| `fill_split` | `DM_VK_FILL_SPLIT` | on with Qualcomm's own driver only (`rt-vk-backend` `lost_fill.rs`) |
| `enc_two` | `DM_VK_ENC_THREADS` (live) | off on every driver: two command encoder threads take the parts of a submission in turn |
| `parts_timed` | (`DM_VK_GPL_GIVEUP=0` turns it off) | on with every driver but Turnip: a pre-rasterization part of a second or more is timed against the whole pipeline of its shader, and the quicker way is kept |
| `pool_giveback_thread` | `DM_VK_GIVEBACK_ASYNC` | on `TurnipAdreno` only: finalized memory pools go back on a thread of their own and their Vulkan memory serves the next ones (`vka_mem.c` `gb_start`). Off elsewhere until a device shows it |
| `oq_off_default_u8` (`PnVkbExecDevice.backend`) | `DM_VK_OCCLUSION` | on `PowerVr` only: GPU occlusion queries default off when unset (`DM_VK_OCCLUSION=1` or `DM_VK_NO_OCCLUSION=0` enables them via `pn_rt_config_occlusion_env_set`); precise queries stall replay encoding and return broken zero counts on fullscreen draws |
| `guarded_log2` | `DM_VK_GUARDED_LOG2` | on with Arm's proprietary driver only |
| `precise_pos` | `DM_VK_PRECISE_POS` | on with Arm's proprietary driver only |
| `push_delta` | `DM_VK_PUSH_DELTA` | on `TurnipAdreno` and `QualcommStock` |
| `prewarm_threads`, `prewarm_startup`, `dyn_filter` | `DM_VK_PREWARM`, `DM_VK_DYN_FILTER` | 4 threads / on; 0 / off on Qualcomm's driver before 512.800 |
| `depth_only_blend`, `desc_lock`, `vin_dyn_off`, `push_desc_profile_off`, `vin_scaled_cvt` | `DM_VK_DEPTH_ONLY_BLEND`, `DM_VK_DESC_LOCK`, `DM_VK_VIN_DYN`, `DM_VK_PUSH_DESC`, `DM_VK_VIN_SCALED_CVT` | on Qualcomm's driver before 512.800 only |
| `skip_timeline_probe` | `DM_VK_TL_HOST` probe | Mesa RADV driver ID |
| `pso_miss_frame_budget_ms` | `DM_VK_PSO_MISS_BUDGET_MS` (live) | 6 on Qualcomm's driver before 512.800 when `prewarm_threads` is 0, 0 elsewhere: with `DM_VK_PSO_ASYNC` a miss's draws are skipped until a background thread made its pipeline; above 0, a frame takes such pipelines that are still queued back and makes them on the frame path until it spent that many ms (`vka_psosync.h` `vkps_budget_take`); a build a thread has started is not waited for |
| `classic_rp` | `DM_VK_CLASSIC_RP` default (a game's `render_pass = classic_rp` policy turns it on; only the switch turns it off) | off on every backend until measured |
| `robust_buffer_access` | `DM_VK_ROBUST_BUFFER` | on `MaliStock` only; the others are not measured |
| `fixed_topology_gs` | `DM_VK_GS_FIXED_TOPOLOGY` | on `MaliStock`: a pipeline with a geometry shader has its primitive topology in it instead of set by the draw. A Mali-G57 (r40p0) draws nothing where both meet; newer drivers of Arm's are not measured |

No code outside `vka_dev.c` and the HAL tests the driver: `rt-vk-backend diag/host/readiness.rs` (which probes before device setup) takes its backend and memory strategy from `vka_hal_backend_name_of` and `vka_hal_mem_strategy_name_of`, and the conformance report its Vulkan implementation from `vka_hal_vulkan_impl` (`scripts/check_driver_branches.py`, baseline empty). `auto_defaults.rs` builds the `[auto]` log lines from the same fields.

`chunk_pass_default` on Qualcomm's driver: the Adreno 810 (device name with `Adreno (TM) 810`, any driver version) does not split inside a pass, after one phone's logs with 512.800.74 ([adreno.md](validation/adreno.md)). From 2026-12-21 (`c17f3406a8`) to 2026-12-23 no Adreno on this driver did. That cost speed on the Adreno 740:

- Retroid Pocket 6, `perf.soak` (pull request #157, `4fb91ee41`): 97 fps, 153 in the baseline before. Its bisect names `c17f3406a8`: 138 to 199 fps before that commit, 97 to 100 after.
- AYN Thor, 2026-12-23, Mario Kart 8 Deluxe standing at the start line, one build (`7080941668`), runs in the order BABBA: `DM_VK_CHUNK_PASS=0` 36.3 and 41.1 fps, `150` 51.0 and 50.8 (the first of the five was refused by the launcher, which had a shader update to do first). Recording took 19.0 and 16.1 ms a frame with `0`, 14.3 with `150`; passes a frame 89 to 93 against 98 to 100.

The same scene and build gave 35.7 fps with `600` against 50.8 with `150`. Four background compiles instead of one (`DM_VK_PSO_SLOTS`, no pipeline cache) gave 51.7 fps against 52.6 and 52.8. Not measured: power draw, other games.

"Qualcomm's driver before 512.800" (`qcom_old`) is driver ID 8 with version 512.x, x below 800 (`qcom_driver_before_512_800`). The table test (`crates/rt-gpu-hal/tests/defaults_tests.rs`) checks every field against the driver-ID expressions the call sites used before, for every backend, Qualcomm driver age and unknown driver ID. `vka_hal_defaults_init` classifies by the driver ID alone, so a driver ID the HAL does not know gets the generic values whatever the vendor, as before.

### Dynamic `USCALED` / `SSCALED` vertex format probing (`vka_dev.c`)

Legacy driver checks forced `PN_QUIRK_SCALED_VERTEX_CVT` unconditionally on `QualcommStock` because pre-`512.800` Qualcomm drivers (such as Adreno 740 `512.676.53`) omitted scaled vertex buffer formats, breaking Scaleform menus and HUD geometry. On newer Qualcomm proprietary drivers such as Adreno 810 (`SM7635`, Android API 36), all six Switch scaled vertex formats are supported in hardware.

`vka_dev.c` probes `vkGetPhysicalDeviceFormatProperties` directly for `VK_FORMAT_FEATURE_VERTEX_BUFFER_BIT` across the six formats:

1. `VK_FORMAT_R8G8_USCALED`
2. `VK_FORMAT_R8G8B8A8_USCALED`
3. `VK_FORMAT_R16G16_SSCALED`
4. `VK_FORMAT_R16G16_USCALED`
5. `VK_FORMAT_R16G16B16A16_SSCALED`
6. `VK_FORMAT_R16G16B16A16_USCALED`

It passes `scaled_vertex_probed = true` and `scaled_vertex_missing = count` into `PnHalProbeInput`. In `hal.rs`, `QualcommStock` only sets `PN_QUIRK_SCALED_VERTEX_CVT` when `!input.scaled_vertex_probed` or `input.scaled_vertex_missing > 0`. On Infinix Note 60 Pro (Adreno 810), `scaled_vertex_missing_count=0` clears bit `6` automatically (`quirks=0x2a`: `SLOW_DYNAMIC_PIPELINE | PREFER_AFBC_READONLY | NO_PLACED_MEMORY`), whereas drivers reporting missing scaled formats retain shader conversion automatically (`DM_VK_VIN_SCALED_CVT` remains available as an explicit override).

### Variables for a custom PanVK driver

`DM_VK_PANVK_HINTS=1` (off by default) sets these before a custom driver named `panfrost` or `panvk` is opened (`panvk_hints.rs`, which `vka_driver.c` gets through rt-vk-backend's `pn_vkb_driver_env`). One the environment has already stays as it is, so each can be changed or cleared alone.

They belong to one third-party build, "PanVK faux123 universal" v2.0.0 (driver info `Mesa 26.3.0-devel (git-30dedff8e1)`, made on Mesa `5a07217f`). Its source is not published: what each does was read from the disassembled library (for the command-stream ones, its v10 code), and none was measured by itself. "All builds" below is v1.1.9 and v2.0.0 of that driver; whether Mesa's own releases read any of them was not established.

| Variable | Read by | Default there | What the value set does |
| --- | --- | --- | --- |
| `PANVK_MEMTRACK=0` | all builds | on (v2.0.0) | no table of live GPU buffers by call stack (a leak finder) |
| `PANVK_B10G11R11_AFBC=1` | v2.0.0 | 0 | B10G11R11 images may be compressed on v9 and later, where the driver refuses it |
| `PANVK_BC_AFRC=1` | all builds | on (v2.0.0), 0 (v1.1.9) | the RGBA8 copies BC textures are decoded to are not stored in AFRC, a lossy fixed-rate format (as with `0`: only 16, 24 and 32 are sizes of it), and 2D BC4, BC5 and BC6H textures are decoded in a render pass (v10 and later; read in v2.0.0) |
| `PANVK_PUSH_SKIP=7` | v2.0.0 | 0 | pushed uniform words: an identical copy is skipped (1), adjacent words are copied at once (2), also across render passes (4); a barrier ends it (v10 and later) |
| `PANVK_SKIP_HEAP_SET=1` | v2.0.0 | 0 | no `HEAP_SET` command for a queue that has the same tiler heap already (v10 and later) |
| `PANVK_TILE_HORIZ=1` | v2.0.0 | unset | the tile order field of fragment jobs is 1, not 0; any value turns it on, `0` too (v10 and later) |

The build reads nine more that are not set:

| Variable | Why not |
| --- | --- |
| `PANVK_BARRIER_NOACCESS` | drops the waits of barriers without access flags, which are valid execution dependencies |
| `PANVK_BARRIER_OPT` | drops cache maintenance of barriers; two of its four bits can leave stale data |
| `PANVK_WAIT_NARROW` | a semaphore wait covers only the queues with work in that submission, not what is submitted later |
| `PANVK_NO_SMC` | draws as if no shader changed its coverage, those with a discard included (v9 only) |
| `PANVK_UBO_PUSH` | `1` is less than the default on v10 and later (`3`), and is the default on v9 |
| `PANVK_SSBO_PUSH`, `PANVK_TXSPUSH`, `PANVK_PRESHADER` | read by the Bifrost v7 code only, and on by default |
| `PANVK_TILER_SPLIT` | what it turns off was not followed to the end |

None of the six changes compiled shaders. `PANVK_UBO_PUSH` does, and is part of the driver's pipeline cache UUID.

## Guest memory aliasing and `ShadowBufferPool`

Switch NVN games allocate textures, vertex buffers, and command data inside guest-mapped memory pools and alias resources at arbitrary offsets. `pn_hal_evaluate` selects one of three `PnMemStrategy` paths in strict precedence:

1. **`PnMemStrategy_PlacedMap` (`0`)**: Selected when `has_placed` is verified by `pn_vkb_placed_works()`, which executes a real `vkMapMemory2KHR` remap at a reserved virtual address (catching drivers like PanVK that advertise `VK_EXT_map_memory_placed` yet reject guest pool remaps). Also detects drivers with unadvertised `vkMapMemory2` placed support (`vka_placed_probe()`).
2. **`PnMemStrategy_ExportedAlias` (`1`)**: Selected when `has_placed` is false and `vka_fd_probe()` succeeds using `VK_KHR_external_memory_fd` (`ExportedAlias`, standard on modern `QualcommStock` devices such as AYN Thor, Poco F6, and Infinix Note 60 Pro). On `MaliStock` the HAL's `ahb_alias` default (`DM_VK_AHB_ALIAS`) takes the same path over AHardwareBuffers instead of an exported fd (`vka_fd_alias.h`), when a startup probe finds the GPU and the CPU seeing each other's writes through the alias; otherwise it stays on `ShadowBufferPool`.
3. **`PnMemStrategy_ShadowBufferPool` (`2`)**: Selected when neither placed mapping nor FD aliasing is usable, or when `force_shadow` (`DM_VK_FORCE_SHADOW=1`) is active for conformance testing.

### `ShadowBufferPool` architecture (`crates/rt-vk-backend/src/memory/shadow.rs`)

The pool mirrors guest memory ranges into host-visible Vulkan buffers, its slabs (`Slab`). `shadow/host.rs` keeps the switch, so that a device without the pool pays one load a call, and hands the pool the device and the live controls. A slab's memory is of the guest memory's type (`V.guest_type`) or another coherent one; `DM_VK_SHADOW_CACHED` prefers a host-cached type, whose copies are flushed and invalidated where it is not coherent. With `V.bda` set a slab has a device address.

A slab's `[lo, hi)` is divided into chunks of `256 KiB` (64 pages of `4 KiB`). Each `Chunk` has:

| Field | Role |
|---|---|
| `active` / `synced` | 64-bit page masks: the pages the GPU reads, and those whose copy has been made |
| `stamp` | the dirty tracker's clock when the chunk was last protected; none while it is not |
| `hot` | `false`: write-protected (cold); `true`: not protected, copied once a submission |
| `streak` | submissions in a row that found a cold chunk written; for a hot one, submissions since it became hot |
| `epoch` | the last submission that looked at the chunk |
| `written` | the newest fence of a submission that writes one of its pages on the GPU |

To avoid scanning tens of megabytes of guest RAM on every GPU submission, the pool uses the page-level write-protect dirty tracking of `crates/rt-memory/src/dirty/`:

```text
  Slab [lo .. hi)
  +-- divided into 256 KiB chunks (64 x 4 KiB pages)
  |
  +-- Per submission (vka_shadow_begin_sub):
      1. Ask the tracker for the slab's span again: a pool may have ended.
      2. Nothing written anywhere since the slab was last clean:
         pass over the whole slab (fast_skips).
      3. A cold chunk that was not written since its stamp:
         copy only its newly read pages, streak = 0.
      4. A cold chunk that was written: streak + 1.
         Below HOT_AFTER (4): protect it again, copy the written pages.
         From HOT_AFTER on: it becomes hot and is not protected again.
      5. A hot chunk: copied once a submission. After COOL_AFTER (60)
         submissions it is protected again and cold.
```

Four implementation details make `ShadowBufferPool` safe and fast under heavy game churn:

- **The span is asked for once a submission**: a pool of the game's may have been destroyed and unmapped since, and its span is then never handed to the tracker again.
- **Hot chunks**: uniform rings and dynamic vertex buffers change every frame, and protecting them again each time costs a fault for every page written. A hot chunk costs none, and becomes cold again after 60 submissions, whether it was still written or not.
- **Safe unmapped-page copies**: both directions ask `dm_guest_unmapped()` first. Where a part of a range is unmapped, `dm_guest_read_mapped()` reads the rest, and what the GPU wrote goes back page by page, preventing host `SIGSEGV` during partial pool reads or GPU-to-CPU write-backs.
- **The CPU's bytes in a storage buffer stay**: a shader may write any part of a storage buffer, and the CPU the rest meanwhile. A chunk with such a buffer keeps its bytes as they were last copied one way or the other, and only the words that differ from them in the slab go back. It costs 256 KiB and one more copy a sync for each such chunk; copies and other writes whose extent is known go back whole, as before.
- **Virtual pools**: slabs are of physical memory, so a write that the game names through a virtual pool is noted for the memory mapped there.
- **Periodic efficiency telemetry (`rt-vk-backend diag/host/perf`)**: Every 5-second performance tick when `vka_shadow_on()` is active, `rt-vk-backend diag/host/perf` queries `vka_shadow_stats(&slabs, &syncs, &fast_skips, &pages_copied, &hot_chunks)` and logs `shadow pool (...): slabs=... syncs=... fast_skips=... (... slabs a sync) pages_copied=... hot_chunks=... untracked=...`; `untracked` counts the slabs whose writes nobody tracks, of which every page the GPU reads is copied for each submission.

On Samsung Galaxy S24 FE (`SM-S731B`, Exynos 2400 Xclipse 940, SPAL `25.3.3`), `ShadowBufferPool` eliminated the `116+ ms` CPU stalls observed with full-slab scanning during *Batman: Arkham Asylum* gameplay.

## Per-format `bcn_native_mask` probing and the software decoder

Nintendo Switch games rely heavily on `BC1` through `BC7` block-compressed textures (`NVNformat` `0x41` through `0x50`). Rather than checking the single coarse `VkPhysicalDeviceFeatures.textureCompressionBC` flag, `vka_dev.c` probes each of the seven BCn families individually via `vkGetPhysicalDeviceFormatProperties` for `VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT | VK_FORMAT_FEATURE_TRANSFER_DST_BIT`:

| Bit | Mask | Probed Vulkan Format | Covered NVN Formats (`bcn_nvn_bit`) | Software Target (`PnBcnTargetFormat`) |
|---|---|---|---|---|
| `0` | `0x01` | `VK_FORMAT_BC1_RGBA_UNORM_BLOCK` | `0x41`, `0x42`, `0x45`, `0x46` (`BC1` RGB/RGBA/sRGB) | `Rgba8Unorm` / `Rgba8Srgb` (`4` Bpp, `8` B/block) |
| `1` | `0x02` | `VK_FORMAT_BC2_UNORM_BLOCK` | `0x43`, `0x47` (`BC2` UNORM/sRGB) | `Rgba8Unorm` / `Rgba8Srgb` (`4` Bpp, `16` B/block) |
| `2` | `0x04` | `VK_FORMAT_BC3_UNORM_BLOCK` | `0x44`, `0x48` (`BC3` UNORM/sRGB) | `Rgba8Unorm` / `Rgba8Srgb` (`4` Bpp, `16` B/block) |
| `3` | `0x08` | `VK_FORMAT_BC4_UNORM_BLOCK` | `0x49`, `0x4A` (`BC4` UNORM/SNORM) | `R8Unorm` / `R8Snorm` (`1` Bpp, `8` B/block) |
| `4` | `0x10` | `VK_FORMAT_BC5_UNORM_BLOCK` | `0x4B`, `0x4C` (`BC5` UNORM/SNORM) | `Rg8Unorm` / `Rg8Snorm` (`2` Bpp, `16` B/block) |
| `5` | `0x20` | `VK_FORMAT_BC6H_UFLOAT_BLOCK` | `0x4F`, `0x50` (`BC6H` SF16/UF16) | `Rgba16Sfloat` (`8` Bpp, `16` B/block) |
| `6` | `0x40` | `VK_FORMAT_BC7_UNORM_BLOCK` | `0x4D`, `0x4E` (`BC7` UNORM/sRGB) | `Rgba8Unorm` / `Rgba8Srgb` (`4` Bpp, `16` B/block) |

When `evaluate_hal` runs:

- `bcn_native = (effective_bcn_mask != 0)`
- `bcn_fallback = (effective_bcn_mask != PN_BCN_MASK_ALL)` (`0x7F`)
- `vka_hal_bcn_needs_fallback(nvn_format)` delegates to `pn_hal_bcn_needs_fallback(mask, nvn_format)`, returning `true` only when `bcn_nvn_bit(nvn_format)` is non-zero and missing from `effective_bcn_mask`.

### Software decoder (`crates/rt-texture/src/bcn.rs`) and routing

What a format is on the device is kept in `crates/rt-vk-backend/src/texture/formats.rs`, for the BCn formats once as blocks and once decoded, keyed by whether `vka_hal_bcn_needs_fallback(nf)` is set. Formats natively supported in `bcn_native_mask` stay compressed on the GPU, while missing formats are decoded by `crates/rt-texture/src/bcn.rs`:

- **`pn_bcn_is_nvn_format(nvn_format)`**: True for `0x41 <= nvn_format <= 0x50`.
- **`pn_bcn_decode_surface(...)`**: Iterates `depth` slices over `4x4` texel blocks (`div_ceil(width, 4)` by `div_ceil(height, 4)`), validating `src_len` and `dst_len` with checked multiplication before decoding `BC1` (565 interpolation + 1-bit punchthrough alpha), `BC2`, `BC3`, `BC4` (unsigned/signed 8-level palettes), `BC5` (dual-channel `RG8`), `BC6H` (all 14 valid modes with signed/unsigned unquantization and `0x3C00` 1.0 alpha), and `BC7` (modes `0` through `7` via `BC7_MODES`, `BC7_PART2`/`BC7_PART3`, anchor indices, p-bits, and channel rotation).

This hybrid routing enables Samsung Galaxy S24 FE SPAL (`bcn_mask = 0x07`) to sample `BC1` through `BC3` directly in hardware while decoding only `BC4` through `BC7` in software. In `tex.rgba_bcn` conformance checks, software `BC1` decode achieves `max_diff = 0/255`.

## Adaptive-HAL RAM tiering, cache ceilings, and thermal control

`crates/rt-gpu-hal` manages both startup resource budgets and dynamic runtime adaptation across `hal.rs` and `adaptive.rs`; the texture cache's limit rules that use them are `crates/rt-texture/src/texlimit.rs`.

### Startup device tier and `MemAvailable` clamp

`evaluate_hal` classifies physical `ram_total_mb` into `PnDeviceTier`, then computes an effective `budget_tier` clamped by `ram_available_mb` (`/proc/meminfo` `MemAvailable`) so a high-RAM device launched under heavy background memory pressure does not over-allocate staging or packer memory:

| Hardware `PnDeviceTier` | `ram_total_mb` | Effective `budget_tier` Clamp | `tex_cache_budget_mb` | `staging_budget_mb` | `packer_recommended_workers` | `packer_mem_budget_mb` |
|---|---|---|---|---|---|---|
| `LowMem` (`0`) | `<= 4096` MiB | Always `LowMem` | `256` MiB | `32` MiB | `1` | `768` MiB |
| `MidRange` (`1`) | `4097` to `8192` MiB | `LowMem` if `avail < 1536` MiB | `512` MiB (`256` clamped) | `64` MiB (`32` clamped) | `2` (`1` clamped) | `1536` MiB (`768` clamped) |
| `HighEnd` (`2`) | `> 8192` MiB | `MidRange` if `avail < 2560` MiB; `LowMem` if `avail < 1536` MiB | `1024` MiB (clamped down) | `96` MiB (clamped down) | `4` (clamped down) | `3072` MiB (clamped down) |

### Image cache ceiling and PSI eviction (`rt-texture texlimit.rs` + `pn_hal_tex_cache_cap_mb`)

During texture cache pruning in `vka_tex.c`, `vka_hal_tex_cache_cap_bytes(in.mem_avail, pressed)` calls `pn_hal_tex_cache_cap_mb` and populates `PnTexLimitIn.hal_cap_bytes` (unless manually overridden by `DM_VK_IMG_LIMIT_MB`):

- `LowMem`: `512` MiB ceiling.
- `MidRange`: `768` MiB ceiling in normal state (or `tex_cache_budget_mb` if larger), dropping to `512` MiB when `pressed` or `mem_avail < 1024` MiB.
- `HighEnd`: uncapped (`0`) in normal state (deferring to `VK_EXT_memory_budget` and `texlimit::limit`), dropping to `1024` MiB when `pressed` or `mem_avail < 1536` MiB.

Inside `texlimit::limit()` (`rt-texture texlimit.rs`), `hal_cap_bytes` integrates cleanly with Linux PSI pressure (`texlimit::PN_TEX_TL_PSI_HOLD = 10.0%`, `texlimit::PN_TEX_TL_PSI_EASE = 3.0%`, `texlimit::PN_TEX_TL_PSI_SHRINK = 25.0%`, `texlimit::PSI_STEP = 8`) and always protects `texlimit::PN_TEX_TL_FLOOR` (`512` MiB) and `in->ws_bytes` (the active `texlimit::PN_TEX_TL_WS_FRAMES = 8` working set). GPU-owned textures stay protected until `texlimit::PN_TEX_TL_GPU_FRAMES = 120` unused frames and are only evicted under shrink pressure if `texlimit::gpu_redrawn` (`texlimit::REDRAW_FRAMES = 4`, `texlimit::REDRAW_RUN = 3`) confirms the game redraws them rather than baking them once at load time.

### Live 5-second thermal and memory-pressure controller (`adaptive.rs`)

Every 5 seconds (`pn_hal_live_due`), `rt-vk-backend diag/host/perf` calls `vka_hal_live_adapt_tick(th, 0, 0)` (the controller does not use the frame times), which passes Android `PowerManager` thermal status (`0..5`) and live `/proc/meminfo` `MemAvailable` to `pn_hal_live_step` (`live.rs`); it adds the kernel's memory pressure itself (`/proc/pressure/memory` `some`/`full` avg10, else the process's major faults per second from `/proc/self/stat`) and steps `adapt_step`:

| `PnThermalLevel` | Enter Threshold (Temp or Android Status) | Step-Down Hysteresis (3 consecutive ticks) | `lsfg_flow_pct` Scaling | `staging_burst_pct` | `gpu_floor_cap_pct` |
|---|---|---|---|---|---|
| `Cool` (`0`) | `< 65.0 C` and status `0` | - | `100%` of `base_flow_pct` | `100%` (or `75%` if `Tight`) | `100%` |
| `Warm` (`1`) | `>= 65.0 C` or status `1..2` | `<= 61.0 C` and status `0` | `85%` of `base_flow_pct` | `75%` | `75%` |
| `Hot` (`2`) | `>= 75.0 C` or status `3` | `<= 71.0 C` and status `< 3` | `65%` of `base_flow_pct` | `50%` | `40%` |
| `Critical` (`3`) | `>= 85.0 C` or status `>= 4` | `<= 81.0 C` and status `< 4` | `0%` (`pause_lsfg = true`) | `25%` | `0%` |

Memory pressure (`PnMemPressure`) computes `tight_enter = max(8% * total, 768 MiB)`, `crit_enter = max(4% * total, 384 MiB)`, and `margin = max(4% * total, 250 MiB)` (on phones whose MemTotal is from 6144 to under 8192 MiB, the 8 GB phones, the floors are 1280 and 800 MiB; smaller phones keep the shares: lmkd killed Hogwarts Legacy on a 7.4 GB phone while `MemAvailable` read 692 to 760 MiB), setting `cache_trim_level` (`0`, `1`, `2`) and pausing LSFG under `Critical` RAM exhaustion. The kernel's stall enters the same levels: PSI `some` avg10 at 10 % Tight, 20 % (or `full` at 10 %) Critical; where PSI is unreadable, 300 and 1,000 major faults a second. A level steps down only when both `MemAvailable` and the stall allow it. These thresholds are proposals to calibrate from the first logs that carry them, not measurements.

The last advice is kept for its readers: `pn_hal_live_cache_trim()` and `pn_hal_live_staging_burst_pct()` (for the image cache in `vka_tex.c` and the upload throttle in `vka_dev.c`, which the memory change wires up; until then memory pressure acts through the frame generation pause at Critical), and `pn_hal_floor_top()`, which caps the GPU clock floor (`DM_VK_GPU_FLOOR`, `vka_dev.c` `floor_top`) at `gpu_floor_cap_pct` (Android's thermal status 1, common in games, already counts as Warm: an explicit `DM_VK_GPU_FLOOR=100` then floors at 75 %; where the kernel's own DCVS is on, any floor above 0 means the highest clock, so there only Critical, 0, has an effect). The tick has its own clock: every frame `rt-vk-backend diag/host/perf` asks `pn_hal_live_due()`, which is true every 5 s, whether or not the pace log (`DM_VK_PACE_LOG`) is on. The `hal-adapt` line is written when the advice changes and ends with `psi_some`, `psi_full` (`?` unreadable), `major_faults` (`-` when PSI was read), `staging` and `floor_cap`.

## Mesa RADV timeline probe skip and Vulkan 1.2 fallback (`vka_dev.c`)

Two targeted device-bootstrap fixes in `engine/gfx/vk_android/vka_dev.c` broaden compatibility across Mesa RADV and older SoC BSPs:

1. **Mesa RADV timeline probe skip (`tl_host_init`)**: When `cfg->dev.tl_host < 0` (auto) and `V.driver_id == VK_DRIVER_ID_MESA_RADV`, `tl_host_init()` immediately sets `V.tl_host = 0` and logs `timelines: skipped host-event probe on Mesa RADV: the GPU signals the timelines`, bypassing the 2-second `tl_zero_query_waits` timeout probe on Samsung Xclipse RADV.
2. **Vulkan 1.2 compatibility tier**: `vka_dev.c` accepts devices reporting `VK_API_VERSION_1_2` (`dev_v13 == 0`) whenever the required promoted KHR/EXT extensions are exposed: `VK_KHR_dynamic_rendering` (plus `VK_KHR_create_renderpass2` and `VK_KHR_depth_stencil_resolve`), `VK_KHR_synchronization2`, `VK_KHR_timeline_semaphore`, `VK_EXT_extended_dynamic_state`, `VK_EXT_extended_dynamic_state2`, `VK_EXT_pipeline_creation_cache_control`, and `VK_EXT_subgroup_size_control`. Device entry points resolve dynamically between core 1.3 and `KHR`/`EXT` suffixes.

## Stall watchdog and GPU breadcrumbs (`vka_dev.c`, `DM_VK_WATCHDOG`)

A freeze in which video and input stop while audio runs on left no `[RED]` line: the GPU hang handling (`DM_VK_HANG_S`) only sees GPU fences that stop. `DM_VK_WATCHDOG=<seconds>` (live, `0` = off, the default) adds a check of the CPU side and the driver calls.

- **Stamps.** Every blocking boundary marks its thread with the call it waits in and since when: `vkQueueSubmit`, `vkWaitForFences`, `vkWaitSemaphores`, `vkAcquireNextImageKHR`, `vkQueuePresentKHR`, `vkCreateGraphicsPipelines` and `vkCreateComputePipelines` (wrapped in the `vk.*` table while the switch is on, so every call site is covered; off, the table holds the driver's own pointers), a game thread's wait for a GPU fence (`vka_wait_done`), and a game thread's wait for room in the replay worker's or the present thread's queue. A stamp is a thread-local atomic word; while the switch is off it costs one relaxed load.
- **Check.** A thread `vk-watchdog` looks once a second. A stamp older than the threshold, or no present for that long (counted from the first present after the switch went on), gives one dump per stall (a `Stall:` line set): every stamped thread with its call and age, the time since the last present, RSS and the thermal level, then the report a GPU hang prints (how far the GPU got in each slot, the submissions held, the GPU-wait queue trace) and the last breadcrumb. The next stall dumps again once this one has ended; nothing is dumped once a GPU hang is declared. A pause without presents (the app in the background) also gives one dump.
- **Breadcrumbs.** With the switch on, `vka_wd_pass_done` (called at each pass end, `vka_rp_end`) writes `{frame, pass serial}` into a 16-byte host-coherent buffer (an execution barrier, then `vkCmdUpdateBuffer`, through the command encoder like every other call). A lost device's report (`hang_declare`) prints the last record the GPU wrote: the last pass it finished, also on drivers without `VK_EXT_device_fault`. The op range inside the pass comes with the command IR.
- **Test.** The conformance scenario `hal.watchdog` lowers the threshold to 300 ms and the check period to 50 ms (`vka_wd_test_config`), puts a one-shot stall into the next call of each kind it can reach (`vka_wd_test_stall`), and checks the dump names that call within the threshold plus two periods, then draws one pass and checks the breadcrumb names it. With the defaults (5 s, checked every second) a stall is named after 5 to 6 s. The `devlost` injection build (`testlab.py run --inject devlost`) then declares a real device loss (the host kept running): the log's breadcrumb line names the scenario's pass.
- **Limits.** The checker wakes every 50 ms while on and every 500 ms while off. The present path's own pipeline table (`vka_present.c` `rk`) copies `vkCreateGraphicsPipelines` once when it is first set up, with or without the wrapper as the switch stood then. The first 64 threads that make a blocking call get a slot (a log line says when they run out). A long pipeline compile is a stamped call too: a threshold below the compile time names it. On RG406V (`perf.soak`, three runs each) the switch on cost 0.39 ms of CPU frame time (12.20 against 11.81 ms, ranges overlapping).

## Learning what a driver cannot take (`guard.rs`, `budget.rs`; in rt-pso `prep_guard.rs`, `compile_guard.rs`, `turn.rs`, `heavy.rs`)

A table of driver versions only knows the drivers someone has tested. These modules let the engine notice what a driver
cannot take on the device it runs on, and step around it, per GPU and driver build, with no driver named in the code:

- **`guard.rs` (`DM_VK_ADAPT`, default on, `0` turns it off; measured on the RG406V and the Thor, 2026-12-17/18):**
  the startup pipeline prewarm is marked in
  `adapt-<vendor>-<device>-<driver version>[-<own driver>].txt` in the game's DM_TEMP folder while it runs. A start that
  finds the mark left behind runs the prewarm a step lower (the HAL's threads, one, off) and says so in a red log line;
  three clean runs (with it off, three starts) take it a step back up, and a step that failed twice on a driver build is
  not tried again. The mark is lifted while the app is in the background, so the system ending a backgrounded app is no
  death. An explicit `DM_VK_PREWARM` wins.
- **Where these files live:** the game's `DM_TEMP` folder (else HOME). `crates/rt-config` `temp_dir` makes sure the
  process can write there: a folder that takes no file, as one a previous installation of the app left with another
  owner, gives way to `$TMPDIR/pn-temp/<the folder's name>` for every file reached through `PnConfigStrId_Temp`
  (the guest's `temp:` mount and its cache storage, which `host_os/fs.rs` reads from the environment, keep the given
  folder), with one red line. A guard file that
  cannot be read or written is a red line of its own.
- **`prep_guard.rs` (rt-pso; `DM_VK_PSO_PREP_GUARD`, default on):** the preparing step writes the program each thread compiles to
  `<parts cache>.inflight`; programs a killed run was inside go to `<parts cache>.skip` and are left out next time.
  It moved here from `vka_pso.c` and `vka_psoguard.h` with the same file layout.
  A thread that has been inside one program for longer than `DM_VK_PSO_PREP_STUCK_S` (90 s) is given up while the
  step waits (`pn_prep_gone`): its program is left out at once (and in `.skip` for the next start), the thread is detached (back from the driver it
  ends), and the step goes on with another one, up to eight in all.
- **`compile_guard.rs` (rt-pso; the same switch):** the pipelines made from a game's shaders outside that step, on any thread.
  `pn_compile_enter` names the pipeline until `pn_compile_leave`; around each driver call between them it stands in a
  mapped page (`<pipeline cache>.inflight`). `crash.c` notes the crashing thread there (`pn_compile_crashed`), and `pn_compile_hold` / `pn_compile_ended` mark an end that
  is no death. The next start judges the page (`judge`) and keeps `<pipeline cache>.skip`. With `compile_lock` on, what
  crashed inside the phone's own library is in `.phone.skip` too, for every driver that leads there (`vendor_compiler`). The rules are in
  [rendering.md](../../reference/rendering.md#the-drivers-shader-compiler-crashes-at-every-start-android).
- **`turn.rs` (rt-pso) and `pipeline/compile.rs` (rt-vk-backend; `compile_lock` in `defaults.rs`, Arm's r49 line and Samsung's own driver):** one call into the driver's compiler at a time.
  `pn_compile_lock_install` replaces the pipeline and pipeline cache entries of the replay's function table, below every
  other wrapper; with another driver only the two that make pipelines, for the crash guard's record, and nothing waits.
  It is the last lock a thread takes, so it cannot close a cycle with the slot gate or `g_sw_mu`. A compile the others waited 90 s for is given up: nobody waits until it
  returns.
- **`heavy.rs` (rt-pso):** the shaders whose build took a second or more on this driver (`<pipeline cache>.heavy`), which the
  background threads build alone. It moved here from `vka_pso.c` with the same file.
- **`budget.rs`:** draws are noted with their pass serial and pixel shader; when the device is lost, the GPU breadcrumb's
  last finished pass names the pass that hung, and its pixel shaders are kept in the guard's file with a tile count
  (4, then 16, 64, 256, 1024 on each further hang) that `pn_budget_tiles` gives the draw path. Cutting the draw is the
  render graph's part.

Log lines come back through `pn_guard_line()` (per thread), so each C call site stays one statement. Wrong pixels are
out of reach of all of this: the engine sees deaths, hangs and time on the device, not a wrong image.

## Multi-SoC hardware verification and gameplay proof

All conformance runs below were verified at commit `b1a76da6d0a9` (`core-0.1.2`):

| Device / SoC / Driver | Mode | Conformance | `PnMemStrategy` | `bcn_native_mask` / Tier | Key Observed Metrics |
|---|---|---|---|---|---|
| AYN Thor (`QCS8550`, Adreno 740, API 33) | Standard | `9/9 PASS` | `ExportedAlias` | `0x7f` | `3.642 s`, `334.34 FPS`, CPU `1.975 ms`, GPU `2.991 ms`, `0.574 W`, `rss_delta=+1.461 MiB` |
| AYN Thor (`QCS8550`, Adreno 740, API 33) | Simulated Mali | `9/9 PASS` | `ShadowBufferPool` | `0x00` | `3.391 s`, `333.33 FPS`, CPU `2.019 ms`, GPU `3.000 ms`, `rss_delta=+0.086 MiB`, `22/22` pcache hits (`0.00 MiB`) |
| Samsung Galaxy S24 FE (`SM-S731B`, Exynos 2400 `s5e9945`, Xclipse 940, SPAL `25.3.3` driver_id `21`, API 37, `7204 MB`) | Standard | `9/9 PASS` | `ShadowBufferPool` | `0x07`, `tier=mid`, `tex_cache=512MB` | `3.408 s`, `254.20 FPS`, `1.927 / 3.934 ms`, `rss_delta=-0.012 MiB` |
| Samsung Galaxy S24 FE (`SM-S731B`, SPAL `25.3.3`, API 37) | Simulated Mali | `9/9 PASS` | `ShadowBufferPool` | `0x00` | `3.407 s`, `248.71 FPS`, `rss_delta=+0.172 MiB` |
| Poco F6 (`Xiaomi 24069PC21G`, `SM8635`, Adreno 735, API 34, `11321 MB`) | Standard | `9/9 PASS` | `ExportedAlias` | `0x7f`, `tier=high`, `tex_cache=1024MB` | `3.592 s`, `254.06 FPS`, `rss_delta=-0.172 MiB` |
| Poco F6 (`SM8635`, Adreno 735, API 34) | Simulated Mali | `9/9 PASS` | `ShadowBufferPool` | `0x00` | `3.578 s`, `246.22 FPS`, `rss_delta=+0.020 MiB` |
| Infinix Note 60 Pro (`INFINIX X6878`, `SM7635`, Adreno 810, API 36, `7391 MB`, `thermal_status_start=moderate`) | Standard | `9/9 PASS` | `ExportedAlias` | `0x7f`, `tier=mid`, `tex_cache=512MB` | `4.049 s`, `368.04 FPS`, `1.450 / 2.717 ms`, `quirks=0x2a`, `scaled_vertex_missing_count=0` |
| Infinix Note 60 Pro (`SM7635`, Adreno 810, API 36) | Simulated Mali | `9/9 PASS` | `ShadowBufferPool` | `0x00` | `3.651 s`, `111.07 FPS`, `rss_delta=+0.262 MiB` |

Real commercial gameplay verification on Samsung Galaxy S24 FE (`SM-S731B`, *Batman: Arkham Asylum*):

- **Samsung SPAL `25.3.3`**: `0 [RED]` lines, `bcn=partial (mask=0x7)`, `ShadowBufferPool`, `30.2 to 58.9 FPS` (overlay `32 FPS`, `31.5 ms` frame, `15.4 ms` GPU, `2.9 W`, `0.8 GB` game RAM), `243 MiB` images (`652`) compared to previous `116+ ms` stalls and `>1.5 GiB` image memory bloat.
- **Mesa RADV 27.0**: `0 [RED]` lines, `skipped host-event probe on Mesa RADV`, `PlacedMap`, `bcn=native (mask=0x7f)`, `26.3 to 59.7 FPS`, `249 MiB` images (`653`).

Real ARM Mali (`MaliStock`, `MaliPanVk`) and PowerVR devices should achieve equivalent stability via `ShadowBufferPool` (on `MaliStock` the AHardwareBuffer alias where its probe passes), Rust `BC1` to `BC7` decoding, and RAM-tier cache limits, pending community `conformance-report.json` submissions and gameplay logs.

## Failure diagnosis guide

| Observed Symptom | Likely HAL Cause | Diagnostic Check / Resolution |
|---|---|---|
| Severe `100+ ms` CPU frame spikes on non-placed driver | `ShadowBufferPool` fallback or disabled `nvn_dirty` write-protect | Check `shadow pool` telemetry in `rt-vk-backend diag/host/perf` for `fast_skips` (clean slabs passed over a sync) and `hot_chunks` |
| Black or missing UI/Scaleform shapes on Qualcomm Stock | Driver omits `USCALED`/`SSCALED` vertex buffer formats | Inspect `scaled_vertex_missing_count` in `hal.probe` or set `DM_VK_VIN_SCALED_CVT=1` |
| Missing `BC4`-`BC7` normal/HDR maps on partial BCn driver | Driver rejected coarse `textureCompressionBC` or omitted upper BCn bits | Verify `bcn_native_mask` in `hal:` init log (`mask=0x07` routes `BC4`-`BC7` to `bcn.rs`) |
| 2-second boot stall or timeline timeout warning on RADV | Host-event timeline probe triggered unnecessarily | Confirm `V.driver_id == 3` (`VK_DRIVER_ID_MESA_RADV`) skips `tl_zero_query_waits` |
| `lmkd` kill or >1.5 GiB image heap bloat on 6-8 GB phone | Uncapped texture cache exceeding `MemAvailable` | Check `hal:` `tier=` / `tex_cache=` line and `hal-adapt:` `mem_pressure=` transitions |

See [conformance.md](conformance.md), [frame-generation.md](frame-generation.md), [thermals-and-efficiency.md](thermals-and-efficiency.md), [gpu-drivers.md](../../players/faq/gpu-drivers.md), and [rendering.md](../../reference/rendering.md) for related diagnostics.

## Authorship and credits

The Multi-GPU Hardware Abstraction Layer (`crates/rt-gpu-hal`), `ShadowBufferPool` dirty-page architecture, per-format BCn probing, Adaptive-HAL tiering, and conformance verification were designed and built by [davdxpx](https://github.com/davdxpx) (**Co-Lead & Chief Architect**), building on upstream Vulkan runtime, memory-limit, and decoder foundations by [igawa6](https://github.com/igawa6).
