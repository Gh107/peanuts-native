# Runtime Configuration, Live Controls, and Universal Epoch Gates

Peanuts Native consolidates startup configuration parsing, typed subsystem policies, lock-free live UI controls, pre-cached string lookups, and cross-subsystem compatibility gates inside `crates/rt-config`, published to C/C++ through [engine/include/pn_engine_config.h](../../../engine/include/pn_engine_config.h) and held for the Vulkan replay by `crates/rt-vk-backend/src/runtime_config.rs`. `engine/gfx/vk_android/vka_rt_config.c` only hands it the game profile's values, which are C macros.

```text
  Process Env / .pnk profile/runtime.toml (profile.bin) / PnLaunchSession
                                    |
                                    v  (resolved once at launch)
  +------------------------------------------------------------------------+
  | crates/rt-config  ->  engine/include/pn_engine_config.h                |
  | - PnEngineConfig (immutable snapshot + 8 Vulkan domain sub-structs)    |
  | - 15 typed subsystem policy enums + PnEngineFamily (0..13)             |
  | - PnConfigStrTable (51 pre-cached startup/live string slots)           |
  | - PnEpochGateId (1..15 across Vulkan, Nvn, Host, Packer in [0 .. 4])   |
  +-------------------+---------------------------------+------------------+
                      |                                 |
          O(1) read   |                                 | frame-boundary
          (zero env)  v                                 v atomic sync (rt-vk-backend diag/host/live.rs)
        Hot Draw / Texture / Exec Loops       PnLiveControls (920 B, 285 atomics)
        (enforced by check_no_hotpath_env.py)  240 ALL_LIVE_KEYS + PN_DBG_LIVE_MASK
```

## Eliminating global `getenv()` sprawl

Reading raw environment variables inside rendering, texture-residency, and host-synchronization loops caused three compounding failures in earlier builds:

1. **Per-draw parsing overhead**: legacy `vka_draw.c` (247 reads), `vka_tex.c` (165 reads), and `hle_nvn.c` (101 reads) queried environment strings directly across thousands of draw calls per frame. Even with per-callsite `VKA_ENV` generation caches, uncached `getenv()` and `vka_env_str()` paths repeatedly scanned `environ`, parsed strings with `strtod()`, and injected branch checks into hot loops.
2. **Compiler optimization barriers**: runtime environment lookups prevent constant folding, dead-branch elimination, and loop-invariant hoisting across draw, PSO, and memory-aliasing paths.
3. **Hidden cross-module mutable state**: 652 switches tracked in [env_switches.tsv](../../reference/env_switches.tsv) plus 17 untracked `PN_*` and `NX_*` `getenv()` reads coupled unrelated subsystems through flat global strings. Flipping a workaround for one title silently altered unrelated titles across the 271-profile corpus.

Auditing the 652-row `env_switches.tsv` corpus established that over half of all switches were never runtime policies:

| Audit bucket | Rows | Share | Core target |
|---|---:|---:|---|
| Debug, diagnostic, path, test, build, and retired Mac keys | 362 | 55.5% | `PnDebugConfig`, `PnConfigStrTable`, packer CLI flags |
| Live-mutable UI and control switches | 41 | 6.3% | Lock-free `PnLiveControls` (expanded to 240 `ALL_LIVE_KEYS`) |
| Startup subsystem policies, launch-context fields, and profile bridges | 124 | 19.0% | 80 policy switches -> 15 typed enums, 32 `PnLaunchSession` fields, 12 retired bridges |
| Driver quirks and capability overrides | 53 | 8.1% | 22 `auto_defaults.rs` flags + 31 HAL/KGSL quirks -> `crates/rt-gpu-hal` |
| Remaining legacy compatibility debt | 72 | 11.0% | Bounded escape hatches tracked toward retirement |

Consolidating the five largest Vulkan hot-path files eliminated **304 raw `getenv()`, `VKA_ENV*`, and `vka_env_*()` call sites across 217 unique keys** and routed them into `PnEngineConfig`, `PnLiveControls`, and `PnConfigStrTable`:

| Migrated Vulkan monolith | Raw env calls removed | Unique keys | Pre-existing in `rt-config` | Newly migrated keys |
|---|---:|---:|---:|---:|
| `engine/gfx/vk_android/vka_dev.c` | 44 | 37 | 4 | 33 |
| `engine/gfx/vk_android/vka_present.c` | 33 | 26 | 1 | 25 |
| `engine/gfx/vk_android/vka_pso.c` | 59 | 40 | 1 | 39 |
| `engine/gfx/vk_android/vka_draw.c` | 89 | 74 | 0 | 74 |
| `engine/gfx/vk_android/vka_tex.c` | 79 | 48 | 0 | 48 |
| **Total (top-5 Vulkan files)** | **304** | **217 unique** | **6** | **211** |

Under `engine/gfx/` and `engine/host/` no env read is left outside the four allowlisted exceptions (unit tests, the conformance runner, the driver loader, the replay tool). The remaining legacy `getenv()` calls sit outside those roots, in the pack worker (`engine/peanuts/pack_worker/`) and the companion runtime (`engine/peanuts/rt/`), and are migrating onto the same boundary.

### CI boundary enforcement (`check_no_hotpath_env.py`)

`scripts/check_no_hotpath_env.py` enforces the single-config-boundary rule in CI and local pre-flight runs:

- **Rust runtime crates**: discovers every `.rs` source under `crates/rt-*` except `crates/rt-config/` (`13` files across `rt-gpu-hal`, `rt-framegen`, and `rt-companion`) and fails on any `std::env::var`, `env::var_os`, or `env::vars*` usage.
- **C/C++ sources, deny-by-default**: every `.c`, `.cc`, `.cpp`, `.h`, `.hpp`, and `.inc` file under `engine/gfx/` and `engine/host/` is checked without a list (`DENY_ROOTS`), plus the Peanuts host services, coop, net, profile, and mod library files named in `MIGRATED_C_FILES` (`engine/peanuts/`, `engine/mods/`). After stripping comments and string literals (`CodeStripper`) it rejects any `getenv()`, `secure_getenv()`, or `VKA_ENV*` call.
- **The `VKA_ENV` boundary**: `vka.h` (declares the cached readers and their macros) and `rt-vk-backend` `diag/host/live.rs` (implements them on `pn_rt_env_get`) may use the `VKA_ENV` kind; `getenv()` stays forbidden there.
- **Allowlist**: exceptions live in `scripts/hotpath_env_allowlist.tsv` (`<path or glob>` TAB `<reason>`, at most 20 entries): unit tests (`engine/**/tests/**`), the conformance runner (`rt-vk-backend diag/host/conformance.rs`), the driver loader (`vka_driver.c`: it opens the driver before rt-config exists and sets Turnip's `FD_DEV_FEATURES`), and the replay tool (`rt-vk-backend diag/host/frame_replay.rs`). An entry that matches no checked file, or a file without an env read left, fails the check, so the list only shrinks. The run ends with `allowlist <n>/20 entries`.

## `PnEngineConfig` C99 ABI architecture

`crates/rt-config` generates [engine/include/pn_engine_config.h](../../../engine/include/pn_engine_config.h) via `cbindgen` (`crates/rt-config/cbindgen.toml`), ensuring deterministic C99/C++ layouts with zero manual struct mirroring.

### Startup resolution (`runtime_config.rs`) and TOML validation (`parse.rs`)

At initialization, `vka_rt_config_init(uint32_t baseline, uint64_t holds_mask)` reads the environment once:

1. Calls `pn_engine_config_from_env(baseline, holds_mask)`, which populates the startup string table (`refresh_strings_from_env()`; `pn_rt_env_refresh`, at the launcher's environment handoff `nxhost_env_changed`, reads it again when something read it before, `DM_TEMP`'s writable folder included), resolves Epoch Gate defaults for `(baseline, holds_mask)`, and parses startup environment overrides (`PnEngineConfig::from_env`).
2. Makes the live controls and synchronizes their initial values via `pn_live_controls_sync_env`.
3. Publishes both together (`OnceLock`) so hot readers access `vka_rt_cfg()`, `vka_rt_live()`, `vka_rt_epoch_active(gate_id)`, `vka_rt_str(id)`, `vka_rt_str_or(id, fallback)`, `vka_rt_live_str(id, out, cap)`, `vka_rt_auto_key_set(key)`, and `vka_rt_debug_flags()` lock-free.

For `.pnk` profile ingestion, `PnEngineConfig::apply_runtime_toml` delegates parsing to `pnk_profile::parse_runtime_toml` (`format = "pnk-runtime/1"`) and validates every `PnEngineFamily`, policy enum discriminant, and integer range (`tex_soft_mips` `0..=3`, `alloc_big_align` fallback, and strict rejection of legacy `"console"` `op_mode` values) with structured `PnConfigParseError` diagnostics.

### Exact C `strtod`/`strtoul` parsing parity (`parse.rs`)

Replacing `VKA_ENV`, `VKA_ENVF`, and `VKA_ENV_OPT` required matching legacy C parsing semantics across all 217 migrated Vulkan keys so zero behavior regressions occur on user `env.txt` overrides:

- **Booleans (`parse_c_bool`)**: extracts the comma-delimited `first_token`, accepts `"1"/"true"/"on"/"yes"` and `"0"/"false"/"off"/"no"` case-insensitively, and falls back to finite `f64 != 0.0` matching C `strtod`.
- **Signed and unsigned integers (`parse_c_i32`, `parse_c_i64`, `parse_c_u32`)**: supports boolean keywords, `0x`/`0X` hexadecimal literals, integer strings, and finite floating-point truncation; `parse_c_u32` clamps negative values to `0` to match `rt-vk-backend diag/host/live.rs`.
- **Comma-delimited option sub-keys (`find_opt`, `parse_opt_f32`, `parse_opt_i32`, `parse_opt_u32`)**: mirrors `vka_opt_find(s, opt)` to parse `<val>,opt1=x,opt2=y` payloads (such as `DM_VK_IMG_PSI=1,hold=10,ease=3,shrink=25`, `DM_VK_SPARSE_RES=1,res_mb=32,dense_mb=128`, `DM_VK_CS_WARM=1,max=256,stop=1000`, `DM_VK_ZLOG=1,min=4096`, and `DM_VK_NANSCAN=2,big=...,lines=...,from=...`).
- **Structured debug expressions**: `parse_hex_list` (comma-separated 64-bit hex shader keys up to 64 entries), `parse_range_watch` (`<hex addr>[+<hex bytes>]` clamped to `4..=64` and 4-byte aligned), `parse_dispatch_skip` (`<from>[,<to>]`), `parse_nanscan_draws` (`<from>[-<to>]`), `parse_peek_words` (`words=<w0>:<w1>:...`), and `parse_one_lane` (`0` -> `-1`, `1[,keys]` -> `1`, else `0` plus up to 16 hex keys).

### Top-level structs and `PnEngineFamily`

`PnEngineConfig` aggregates startup identity, epoch pins, memory layout, pacing, display defaults, subsystem policy structs, active-feature gates, debug flags, and the 8 Vulkan domain sub-structs:

```c
typedef struct PnEngineConfig {
    struct PnGameIdentity identity;        /* title_id, build_id[32], engine_family */
    uint32_t baseline_epoch;               /* .pnk kit baseline epoch */
    uint64_t epoch_holds_mask;             /* bitmask of explicitly held gates */
    struct PnMemoryLayout memory;          /* Horizon VA + pool caps */
    struct PnPacingPolicy pacing;          /* fps_limit*, fps_target, present_interval */
    struct PnDisplayDefaults display;      /* op_mode, needs_firmware_fonts, movie_nv12 */
    struct PnGpuPolicyConfig gpu;          /* 9 GPU policy enums + chunk/residency caps */
    struct PnNvnPolicyConfig nvn;          /* replay_threading, drop_pool_ft, dirty_block_* */
    struct PnHostPolicyConfig host;        /* thread_pacing, spin_budget_us, audio_clock */
    struct PnPowerPolicyConfig power;      /* gpu_floor*, adpf, thermal_cap_30fps */
    struct PnActiveFeatures features;      /* 8 opt-in feature booleans (all false) */
    struct PnDebugConfig debug;            /* 64-bit flags + any_active fast guard */
    struct PnVulkanDevConfig dev;          /* vka_dev.c / rt-vk-backend diag/host/perf / vka_worker.c */
    struct PnPresentConfig present;        /* vka_present.c */
    struct PnPsoConfig pso;                /* vka_pso.c / vka_shlib.c */
    struct PnDrawConfig draw;              /* vka_draw.c */
    struct PnTexConfig tex;                /* vka_tex.c */
    struct PnExecConfig exec;              /* vka_exec.c / rt-vk-backend diag/host/nanscan.rs */
    struct PnMemConfig mem;                /* vka_mem.c / vka_fd_alias.h */
    struct PnShaderConfig shader;          /* vka_shader.c / vka_spvpatch.c */
} PnEngineConfig;
```

- **`PnGameIdentity`**: `title_id` (`u64`), `build_id[32]`, and `engine_family` (`PnEngineFamily`: `Custom = 0`, `NintendoSead = 1`, `UnityModern = 2`, `Unity2018 = 3`, `Ue3 = 4`, `Ue4 = 5`, `Ue5 = 6`, `GameFreak = 7`, `Monolith = 8`, `Platinum = 9`, `Ktgl = 10`, `DotnetMonogame = 11`, `GuestVkSpirv = 12`, `Falcom = 13`).
- **`baseline_epoch` (`u32`) and `epoch_holds_mask` (`u64`)**: active kit behavior epoch and per-gate hold bitmask.
- **`PnMemoryLayout`**: Horizon address-space geometry (`mem_reserve = 0x2000_0000`, `mem_alias = 0x1_0000_0000`, `sys_resource = 0x1000_0000`, `app_pool = 0xCD50_0000`, `mem_stack = 0x1000_0000`, `stdalloc_cap = 0`, `address_space_bits = 36`, `alloc_big_align = true`).
- **`PnPacingPolicy` and `PnDisplayDefaults`**: frame caps (`fps_limit`, `fps_limit_max`, `fps_limit_min`, `fps_target`), `PnPresentIntervalPolicy` (`Display = 0`, `Game = 1`), `fps_limit_present`, `fps_hold`, `fps_decouple`, `fps_step_elapsed`, `PnOpModePolicy` (`Auto = 0`, `Handheld = 1`, `Docked = 2`), `needs_firmware_fonts`, and `movie_nv12_colorspace`.
- **`PnActiveFeatures`**: eight opt-in feature booleans (`companion_active`, `coop_active`, `online_active`, `cheats_active`, `mods_active`, `overlay_active`, `shader_watch_active`, `framegen_active`), all defaulting to `false` and verified by `pn_engine_config_is_zero_idle_cost()`.
- **`PnDebugConfig`**: 64-bit `flags` bitmask, single-branch `any_active` short-circuit boolean, and seven startup capture flags (`boot_prof`, `guest_dbg`, `fs_log`, `rt_log`, `vk_validate`, `nanscan`, `stats_overlay`).
- **`PnLaunchSession`**: per-launch user state kept strictly outside `.pnk` kits (`PnGameLanguage`, 128-bit `user_uid_lo`/`user_uid_hi`, `dlc_owned`, `cheats_enabled`, `PnCoopMode` (`Off`, `Auto`, `Host`, `Join`), `coop_port`, `coop_internet`/`tcp`/`discovery`, `coop_mods_hash`, `online_enabled`, `res_scale_pct`, `time_offset_secs`/`fixed_time_unix`/`has_fixed_time`, `PnControllerLayout` (`Switch`, `Labelled`, `Custom`), `rumble_enabled`, `amiibo_enabled`, `audio_follow_enabled`, and `companion_requested`).

### All 15 typed Core Policy enums

`crates/rt-config/src/policy.rs` collapses 80 startup policy switches into 15 `#[repr(u8)]` enums grouped across four subsystem policy structs (`PnGpuPolicyConfig`, `PnNvnPolicyConfig`, `PnHostPolicyConfig`, `PnPowerPolicyConfig`):

| # | Policy enum (`Pn*Policy`) | Owning struct field | Variants (`0`, `1`, `2`, `3`) | Cool default |
|---|---|---|---|---|
| 1 | `PnTexResidencyPolicy` | `gpu.tex_residency` | `Standard`, `PreserveGpuOnce`, `AggressiveEvict`, `FixedMb` | `Standard` |
| 2 | `PnTexUploadTrackPolicy` | `gpu.tex_upload_track` | `Follow`, `Flush`, `FlushAndDirty` | `Follow` |
| 3 | `PnTexLingerPolicy` | `gpu.tex_linger` | `Off`, `GpuDrawn`, `FreshFrameRt` | `FreshFrameRt` (epoch >= 2) |
| 4 | `PnTexSoftMipsPolicy` | `gpu.tex_soft_mips` | `Off`, `Drop1`, `Drop2`, `Drop3` | `Off` |
| 5 | `PnRenderPassPolicy` | `gpu.render_pass` | `Dynamic`, `ClassicRp` | `Dynamic` |
| 6 | `PnBarrierModePolicy` | `gpu.barrier_mode` | `Coalesced`, `StrictLegacy` | `Coalesced` |
| 7 | `PnPsoPrepPolicy` | `gpu.pso_prep` | `Disabled`, `SeededAndLearned`, `ForcedIgnoreRam` | `SeededAndLearned` |
| 8 | `PnPsoAsyncPolicy` | `gpu.pso_async` | `AsyncSkipWarm`, `SyncOnFrame` | `AsyncSkipWarm` |
| 9 | `PnSparseTexturePolicy` | `gpu.sparse_textures` | `Auto`, `ForceEmulated`, `Disabled` | `Auto` |
| 10 | `PnNvnReplayThreadingPolicy` | `nvn.replay_threading` | `Worker`, `Inline` | `Worker` (epoch >= 4) |
| 11 | `PnThreadPacingPolicy` | `host.thread_pacing` | `PowerSave`, `Balanced`, `LowLatency` | `PowerSave` (epoch >= 4) |
| 12 | `PnCorePreemptPolicy` | `host.core_preempt` | `Off`, `YieldOnSvc`, `TimedLock20s` | `Off` |
| 13 | `PnAudioClockPolicy` | `host.audio_clock` | `Own`, `Frames` | `Frames` |
| 14 | `PnGpuFloorPolicy` | `power.gpu_floor` | `Off`, `AutoHysteresis`, `FixedPct` | `Off` (`gpu_floor_pct = 0`) |
| 15 | `PnAdpfPolicy` | `power.adpf` | `Off`, `HintOnly`, `GpuBoost` | `HintOnly` |

### All 8 Vulkan domain sub-structs (`vulkan.rs`)

Startup-immutable Vulkan replay switches live in eight C99 sub-structs inside `PnEngineConfig`. Fields defaulting to `-1` represent driver-probed `auto_defaults.rs` sentinels, while `auto_env_set_mask` records which of the **22 `AUTO_ENV_KEYS`** were explicitly set in the startup environment (`pn_rt_config_auto_key_is_set` / `vka_rt_auto_key_set`):

1. **`PnVulkanDevConfig` (`vka_dev.c`, `rt-vk-backend diag/host/perf`, `rt-vk-backend diag/host/replay_worker.rs`)**:
   - Driver-probed sentinels (`-1` auto, `0` off, `1` on): `desc_lock`, `push_storage` (also `2`, check mode), `fill_split`, `mesh`, `mesh_emu`, `vin_dyn`, `vin_scaled_cvt`, `tl_host`.
   - Counters, ring capacities, and masks: `event_wait` (`1`), `memlog_mb` (`512`), `auto_env_set_mask` (`u32`), `red_repeat` (`1`), `longframe_threads_ms` (`250`), `worker_frames` (`1`), `qs_trace` (`512`, max `65536`), `event_log` (`0`).
   - Feature and simulation flags: `validate` (`false`), `guest_fpcr` (`false`), `compile_trace` (`false`), `device_fault` (`true`), `device_fault_env_set`, `xfb` (`true`), `fb_loop` (`true`), `ubwc_rawview` (`true`), `rc_gpu` (`false`), `tu_flushall` (`false`), `gpl` (`true`), `gate_event` (`true`), `gpu_floor_kgsl` (`true`), `force_shadow` (`false`), `force_bcn_fallback` (`false`), `force_no_null_desc` (`false`), `adpf_enabled` (`true`), `adpf_pipeline` (`true`), `worker_enabled` (`true`), `compat` (`DM_COMPAT`, `true`: the fix table of the signed kits applies once the device is known, `vka_rt_config_compat`).
   - `AUTO_ENV_KEYS` bit assignments (`0..22` in `auto_env_set_mask`): `DM_VK_MESH`, `DM_VK_VIN_DYN`, `DM_VK_PREWARM`, `DM_VK_DYN_FILTER`, `DM_VK_DEPTH_ONLY_BLEND`, `DM_VK_DESC_LOCK`, `DM_VK_PSO_SLOTS`, `DM_VK_PRESENT_GATE_WAIT`, `DM_VK_ZSHARE_MAX_MB`, `DM_VK_FSR3_WAVE`, `DM_VK_SUBGROUP_GS`, `DM_VK_SHUFFLE_LDS`, `DM_VK_QUAD_SHFL`, `DM_VK_CS_WARM`, `DM_VK_PUSH_DELTA`, `DM_VK_ONE_LANE`, `DM_VK_GS_FILL`, `DM_VK_IMG_DECL`, `DM_VK_VIN_SCALED_CVT`, `DM_VK_SUBGROUP_PIN`, `DM_VK_MESH_PREPASS_SKIP`, `DM_VK_PUSH_DESC`, `DM_VK_PRESENT_QUEUE`.
2. **`PnPresentConfig` (`vka_present.c`)**:
   - `selftest_frames` (`0`), `swap_rb` (`-1` profile `DM_GAME_SWAP_RB` or `0`), `test_hang_mode` (`0` off, `1` next fence, `2` unreachable), `test_hang_at` (`600`), `dm_fps` (`30`, `60`, or `0`), `tl_no_prewait` (`false`).
3. **`PnPsoConfig` (`vka_pso.c`, `vka_shlib.c`)**:
   - Pipeline cache and prewarm: `pcache_keep_pct` (`50`), `pcache_disabled` (`false`), `prewarm` (`-1` auto `V.qcom_old ? 0 : 4`, `0..4`), `prewarm_seed` (`true`), `prewarm_max` (`8192`), `prewarm_mem_mb` (`2048`), `prewarm_why` (`64`), `shaderwatch` (`false`), `glslc_capture` (`false`), `adapt` (`1`).
   - Shader-parts preparation and compute lanes: `depth_only_blend` (`-1`), `cs_warm` (`-1` auto `Turnip`), `cs_warm_max` (`256`), `cs_warm_stop_ms` (`1000`), `pso_async` (`0..=4`, default `0`), `pso_link_now` (`true`), `pso_prep` (`1`), `pso_prep_cover` (`true`), `pso_prep_depth0` (`-1`), `pso_parts_keep_mb` (`640`), `pso_parts_delta` (`true`), `pso_prep_guard` (`true`), `pso_prep_min_avail_mb` (`1024`), `pso_prep_threads` (`4`), `cs_lane` (`2`), `cs_lane_mem_mb` (`1024`).
4. **`PnDrawConfig` (`vka_draw.c`)**:
   - Address watch and pass policies: `range_watch_addr` (`0`), `range_watch_len` (`0` or `4..=64` 4-byte aligned), `classic_rp` (`-1` policy default), `zlog` (`false`), `zlog_min_px` (`4096`), `gmem_reach_mb` (`0`), `shared_spill_mb` (`16`), `sb_unbounded` (`true`), `ub_peek_reread` (`true`), `mesh_log` (`false`), `disp_obj_all` (`false`), `tex_peek_all` (`false`).
   - Fixed-capacity shader-key tables: `disp_obj_keys[64]` (`disp_obj_nkeys`), `sb_peek_keys[64]` (`sb_peek_nkeys`, `sb_peek_words[8]`, `sb_peek_nwords`), `ub_peek_keys[64]` (`ub_peek_nkeys`, `ub_peek_words[8]`, `ub_peek_nwords`), `tex_peek_keys[64]` (`tex_peek_nkeys`), `draw_skip_keys[64]` (`draw_skip_nkeys`).
5. **`PnTexConfig` (`vka_tex.c`)**:
   - `sparse_plain_all` (`-1`), `zerolog_limit` (`0`), `tex_linger_fresh` (`-1`), `samp_slots` (`32768`), `img_decl_remake` (`-1`), `img_family` (`true`), `sparse_plain_track` (`true`), `tex_linger` (`true`), `pool_fb` (`true`), `share_miss` (`false`), `sparse_res` (`true`).
6. **`PnExecConfig` (`vka_exec.c`, `rt-vk-backend diag/host/nanscan.rs`)**:
   - `nanscan_serial` (`0`), `nanscan_fs` (`0`), `nanscan_from_frame` (`-1`), `skip_warn_pct` (`5`), `ts_log` (`0`), `rc_log_lines` (`0`), `nanscan_level` (`0..=2`), `nanscan_big_bits` (`0.0`), `nanscan_lines` (`0` -> `200`), `nanscan_step` (`64`), `nanscan_draws_from` (`0`), `nanscan_draws_to` (`u32::MAX`), `occlusion` (`true`), `mesh_scan_always` (`false`).
7. **`PnMemConfig` (`vka_mem.c`, `vka_fd_alias.h`)**:
   - `mem_fileback_ram_gb` (`9`), `place_part_mb` (`1024`), `giveback_async` (`-1`), `mem_fileback` (`-1`), `placed` (`true`), `prefault` (`true`), `release_part` (`true`), `defer_free` (`false`), `lc_global` (`true`), `vwin` (`true`), `fd_alias` (`true`), `pool_blocks` (`true`).
8. **`PnShaderConfig` (`vka_shader.c`, `vka_spvpatch.c`)**:
   - `one_lane_keys[16]`, `one_lane_mode` (`0`), `one_lane_nkeys` (`0`), `subgroup_pin` (`-1`), `subgroup_gs` (`-1`), `shuffle_lds` (`-1`), `i64_addr_lower` (`-1`), `tex_dyn` (`-1`), `gs_fill` (`-1`), `quad_shfl` (`-1`), `guarded_log2` (`-1`), `vs_layer` (`-1`), `msaa_down` (`0`), `precise_pos` (`-1`), `quad_deriv` (gate `VkQuadDeriv`), `img_decl` (`-1`), `one_lane_base` (`true`), `shlib_check` (`false`), `table_pool` (`true`), `cs_img_ubo` (`true`), `fout_comps` (`true`), `gs_claim` (`true`), `demote_kill` (`true`), `pool_relay` (`0`; `DM_VK_POOL_RELAY`: a vertex module's pool reads relayed through the pixel stage on a device without vertex-pipeline stores), `alpha_freeze` (`true`; `DM_VK_ALPHA_FREEZE`: an alpha-tested pipeline's pixel module with the test's function folded in instead of a specialization constant), `spec_fold` (`false`; `DM_VK_SPEC_FOLD`: every stage's specialization folded in), `pos_invariant` (`false`; `DM_VK_POS_INVARIANT`: position outputs made `Invariant`), `fold` (the three as the relay cache's bits: 1 alpha, 2 every stage, 4 the position invariant).

### 51-slot `PnConfigStrTable` (`PnConfigStrId`)

String environment values live in `crates/rt-config/src/strings.rs` behind `PnConfigStrId` (`CONFIG_STR_COUNT = 51`):

- **Startup strings (`pn_rt_config_str` / `pn_rt_config_str_or`)**, read again only at the environment handoff (`pn_rt_env_refresh`): stored as `CString` allocations in a process-lifetime `StringArena` and published through `STARTUP_PTRS` (`[AtomicPtr<c_char>; 51]`). Empty strings normalize to `NULL`, matching `getenv()` / `vka_env_str()` unset semantics without ever freeing pointers handed to C.
- **Mutable live strings (`pn_rt_config_live_str` / `pn_rt_config_set_live_str`)**: protected by `LIVE_STRINGS` (`Mutex<[Option<String>; 51]>`) and copied into caller buffers for the **15 live-updatable string IDs** (`is_live() == true`):

| ID | `PnConfigStrId` | Env key | Mode | ID | `PnConfigStrId` | Env key | Mode |
|---:|---|---|---|---|---|---|---|
| 0 | `Temp` | `DM_TEMP` | Startup | 23 | `RtLog` | `DM_VK_RT_LOG` | Live |
| 1 | `Home` | `HOME` | Startup | 24 | `PictureAspect` | `DM_VK_PICTURE_ASPECT` | Live |
| 2 | `TuDebug` | `TU_DEBUG` | Startup | 25 | `NdsrInput` | `DM_VK_NDSR_INPUT` | Live |
| 3 | `GlslcCapture` | `DM_GLSLC_CAPTURE` | Startup | 26 | `GpuFloorVia` | `DM_VK_GPU_FLOOR_VIA` | Live |
| 4 | `ProfilePairs` | `DM_PROFILE_PAIRS` | Startup | 27 | `Prewarm` | `DM_VK_PREWARM` | Startup |
| 5 | `ProfilePrograms` | `DM_PROFILE_PROGRAMS` | Startup | 28 | `Driver` | `DM_VK_DRIVER` | Startup |
| 6 | `ProfileManifest` | `DM_PROFILE_MANIFEST` | Startup | 29 | `Ctl` | `DM_CTL` | Startup |
| 7 | `Pcache` | `DM_VK_PCACHE` | Startup | 30 | `NvnGpuTs` | `DM_NVN_GPU_TS` | Startup |
| 8 | `PrewarmFile` | `DM_VK_PREWARM_FILE` | Startup | 31 | `PlaceJoinMb` | `DM_VK_PLACE_JOIN_MB` | Live |
| 9 | `PeekDump` | `DM_VK_PEEK_DUMP` | Startup | 32 | `MemFilebackKinds` | `DM_MEM_FILEBACK_KINDS` | Startup |
| 10 | `DrawSkipKey` | `DM_VK_DRAW_SKIP_KEY` | Live | 33 | `TmpDir` | `TMPDIR` | Startup |
| 11 | `BindLog` | `DM_VK_BIND_LOG` | Live | 34 | `ShlibMods` | `DM_VK_SHLIB_MODS` | Startup |
| 12 | `DispatchSkipKey` | `DM_VK_DISPATCH_SKIP_KEY` | Live | 35 | `Shlib` | `DM_VK_SHLIB` | Startup |
| 13 | `TexStatsTable` | `DM_VK_TEX_STATS_TABLE` | Live | 36 | `ShlibCheck` | `DM_VK_SHLIB_CHECK` | Startup |
| 14 | `SbPeek` | `DM_VK_SB_PEEK` | Startup | 37 | `NvnShdump` | `DM_NVN_SHDUMP` | Startup |
| 15 | `UbPeek` | `DM_VK_UB_PEEK` | Startup | 38 | `SpvOverride` | `DM_VK_SPV_OVERRIDE` | Startup |
| 16 | `TexPeek` | `DM_VK_TEX_PEEK` | Startup | 39 | `NvnCapture` | `DM_NVN_CAPTURE` | Startup |
| 17 | `RangeWatch` | `DM_VK_RANGE_WATCH` | Startup | 40 | `BuildCommit` | `DM_BUILD_COMMIT` | Startup |
| 18 | `DispObj` | `DM_VK_DISP_OBJ` | Startup | 41 | `TexStats` | `DM_VK_TEX_STATS` | Live |
| 19 | `Bisect` | `DM_VK_BISECT` | Live | 42 | `LsfgDll` | `DM_LSFG_DLL` | Startup |
| 20 | `SkipFs` | `DM_VK_SKIP_FS` | Live | 43 | `Fsr3Out` | `DM_VK_FSR3_OUT` | Live |
| 21 | `DispatchSkip` | `DM_VK_DISPATCH_SKIP` | Live | 44 | `GuestVulkan` | `DM_GUEST_VULKAN` | Startup |
| 22 | `NanscanDump` | `DM_VK_NANSCAN_DUMP` | Live | 45 | `OneLane` | `DM_VK_ONE_LANE` | Startup |
|  |  |  |  | 46 | `Ir3ShaderDebug` | `IR3_SHADER_DEBUG` | Startup |
|  |  |  |  | 47 | `ResScale` | `DM_RES_SCALE` | Startup |
|  |  |  |  | 48 | `ResScalePot` | `DM_RES_SCALE_POT` | Startup |
|  |  |  |  | 49 | `CompatSkip` | `DM_COMPAT_SKIP` | Startup |
|  |  |  |  | 50 | `CapsOff` | `DM_VK_CAPS_OFF` | Startup |

### Eight pre-init non-latching helpers

Because early Android surface creation (`nxhost_set_window`), `vka_hal_init`, `vka_framegen`, and `vka_perf` can query specific switches before `vka_rt_config_init()` runs, `crates/rt-config/src/parse.rs` exports **seven pre-init non-latching FFI helpers** that read `std::env::var` cleanly without latching global state:

1. `pn_rt_config_selftest_frames_env()` (`NXHOST_VK_SELFTEST`, via `vka_rt_selftest_frames`)
2. `pn_rt_config_red_repeat_env()` (`DM_VK_RED_REPEAT`, via `vka_rt_red_repeat`)
3. `pn_rt_config_force_no_null_desc_env()` (`DM_VK_FORCE_NO_NULL_DESC`, via `vka_rt_force_no_null_desc`)
4. `pn_rt_config_lsfg_env(&enabled, &mult, &target, &flow)` (`DM_LSFG*`, via `vka_rt_lsfg_env`)
5. `pn_rt_config_hal_force_flags_env(&force_shadow, &force_bcn_fallback)` (`DM_VK_FORCE_SHADOW` / `DM_VK_FORCE_BCN_FALLBACK`, via `vka_rt_hal_force_flags`)
6. `pn_rt_config_fd_alias_env()` (`DM_VK_FD_ALIAS`, via `vka_rt_fd_alias_enabled`)
7. `pn_rt_config_thermal_cap_env()` (`DM_THERMAL_CAP`, via `vka_rt_thermal_cap`)
8. `pn_rt_config_force_no_vstores_env()` (`DM_VK_FORCE_NO_VSTORES`, a test switch; `crates/rt-vk-backend` `pn_vkb_pool_reads_flags` reads it once, at device init, and keeps it)

## Lock-free `PnLiveControls` and UI synchronization

Live in-game settings and diagnostic toggles bypass startup immutability via `PnLiveControls` (`crates/rt-config/src/live.rs`). Its C ABI layout is verified by compile-time assertions in `crates/rt-config/src/lib.rs` to be **920 bytes** (`align_of::<PnLiveControls>() == 8`, size-grouped ordering using `PN_ATOMIC(T)`, mapping to `_Atomic(T)` in C11 and `std::atomic<T>` in C++):

| Size group | Count | Byte total | Representative atomic fields |
|---|---:|---:|---|
| 64-bit atomics (`PN_ATOMIC(uint64_t)`) | 22 | 176 B | `debug_flags`, `log_from_frame`, `bisect_mask`, `bisect_val`, `dispatch_skip_from`, `dispatch_skip_to`, `skip_fs_keys[8]`, `tex_stats_keys[8]` |
| 32-bit atomics (`PN_ATOMIC(uint32_t)` / `int32_t`) | 157 | 628 B | `generation`, 22 quick-menu settings (`lsfg_*`, `fsr*`, `ndsr*`, `gsr2_clarity`, `dlss_sharp`, `crt_*`, `picture_*`, `drs_range_packed`, `opmode`, `rumble_gain_bits`, `pad_*_bits`, `motion_sens_bits`), and 134 Vulkan live controls (`chunk_draws`, `chunk_pass_draws`, `gpu_floor_*`, `pcache_save_*`, `tbuf_*`, `gsr2_ovr_*`) |
| 1-byte atomics (`PN_ATOMIC(bool)`) | 106 | 106 B | 14 quick-menu booleans (`lsfg_enabled`, `fsr_enabled`, `dlss_enabled`, `overlay_visible`, `pretransform`, `rumble_enabled`, `motion_enabled`) and 92 Vulkan live booleans (`ubwc`, `zshare`, `tex_track`, `pass_keep`, `vb_filter`, `bar_scoped`, `enc_enabled`, `imgmem`, `adpf_gpu`) |

Floating-point live controls are stored as IEEE-754 `f32::to_bits()` integers (`*_bits`) and multi-part fields (`picture_aspect_packed`, `drs_range_packed`) pack `(hi << 16) | lo` into single 32-bit atomics so every field updates atomically with `Ordering::Release` and reads with `Ordering::Acquire` or `Ordering::Relaxed`.

### Frame-boundary sync in live control

`rt-vk-backend` `diag/host/live.rs` and `diag/live_switches.rs` synchronize **240 registered keys** (`ALL_LIVE_KEYS`) without locking draw or texture threads:

1. **Enqueue (`dm_gfx_ctl_env`)**: the `DM_CTL` reader thread pushes incoming `env KEY=VALUE` updates into the queue (`Switches::queue`) and sets `PENDING` with the current frame index.
2. **Frame-boundary commit (`vka_ctl_sub`)**: at the first submission after the next present (under the submit lock, when no submission is recording), `apply()` moves the queue into the table of switches set live (the process environment stays as it is), and `sync_key()` stores the quick-menu keys, takes the remaining ones through `PnLiveControls::apply_kv`, which moves `live->generation`, and sets the live strings (`pn_rt_config_set_live_str()`).
3. **Launcher sync (`nxhost_env_changed`)**: bumps `vka_env_gen` and calls `sync_all()`, which runs `pn_live_controls_sync_env(live)`, syncs all 15 live strings, and increments `live->generation`.
4. **Lock-free hot reads**: render, present, and audio threads read `atomic_load_explicit(&live->field, memory_order_acquire)` or `memory_order_relaxed` directly with zero mutex contention.

### 64-bit `PN_DBG_*` diagnostic bitmask

`crates/rt-config/src/vulkan.rs` defines 56 diagnostic flags (`PN_DBG_BOOT_PROF` at `1 << 0` through `PN_DBG_NVN_CAPTURE` at `1 << 55`) and composes five domain masks plus `PN_DBG_LIVE_MASK`:

- **`PN_DBG_DRAW_MASK` (25 flags)**: `PN_DBG_RT_LOG`, `ZLOG`, `SB_PEEK`, `UB_PEEK`, `TEX_PEEK`, `RANGE_WATCH`, `PEEK_DUMP`, `BIND_LOG`, `BISECT`, `SKIP_FS`, `DRAW_SKIP_KEY`, `DISPATCH_LOG`, `DISPATCH_SKIP`, `DISPATCH_SKIP_KEY`, `DISP_OBJ`, `MESH_LOG`, `SAMP_LOG`, `SHADER_STATS`, `TBUF_LOG`, `SB_WATCH`, `GMEM_REACH`, `PROF`, `NANSCAN_DUMP`, `XP_TS`, `TEX_STATS_TABLE`.
- **`PN_DBG_TEX_MASK` (8 flags)**: `PN_DBG_SAMP_LOG`, `ZEROLOG`, `SHARE_MISS`, `NANSCAN_DUMP`, `XP_TS`, `POOL_SLOT_BIND`, `EAGER_TEX`, `MEMLOG_IMG`.
- **`PN_DBG_PRESENT_MASK` (2 flags)**: `PN_DBG_PRESENT_TRACE`, `PN_DBG_TEST_HANG`.
- **`PN_DBG_DEV_MASK` (6 flags)**: `PN_DBG_VK_VALIDATE`, `COMPILE_TRACE`, `GUEST_FPCR`, `TL_POLL`, `DONE_LAST`, `GPU_FLOOR_LOG`.
- **`PN_DBG_PSO_MASK` (1 flag)**: `PN_DBG_GPL_PROBE`.
- **`PN_DBG_LIVE_MASK` (30 flags)**: merges dynamic live diagnostic toggles from `PnLiveControls::debug_flags` with startup-only bits from `PnEngineConfig::debug.flags & ~PN_DBG_LIVE_MASK` inside `vka_rt_debug_flags()`.

In production runs, `PnDebugConfig::any_active == false` and `debug_flags == 0`, allowing hot draw and texture loops to skip all diagnostic checks in a single predicted-not-taken branch (`if (__builtin_expect((flags & PN_DBG_DRAW_MASK) != 0, 0))`).

## Universal Epoch Gates specification

Silent default changes across releases break titles whose timing, memory residency, or render-pass behavior depended on earlier runtime behavior. Universal Epoch Gates (`crates/rt-config/src/epochs.rs`) replace ad-hoc Vulkan-only `vka_dgate` lookups with a versioned, cross-subsystem gate registry spanning all four `PnEpochSubsystem` domains (`Vulkan = 0`, `Nvn = 1`, `Host = 2`, `Packer = 3`).

The runtime defines an active compatibility window `[PN_EPOCH_FLOOR .. PN_EPOCH_CURRENT]`, currently **`[0 .. 4]`**:

- **`PN_EPOCH_FLOOR = 0`** (`pn_epoch_floor()`): newest retired epoch whose legacy fallback code has been deleted (tracked in [env_gates_retired.tsv](../../reference/env_gates_retired.tsv)).
- **`PN_EPOCH_CURRENT = 4`** (`pn_epoch_current()`): highest epoch supported by the runtime. Epochs `1..=3` mirror legacy `vka_dgates.h`; epoch `4` introduces multi-subsystem thermal, NVN, Host, and Packer gates.
- **`pn_epoch_window_status(baseline)`**: returns `PnBaselineWindowStatus_BelowFloor` (`0`, kit needs a silent `.pnk` update), `PnBaselineWindowStatus_InWindow` (`1`), or `PnBaselineWindowStatus_AboveCurrent` (`2`, kit targets a newer app; gates up to `E` apply).
- **`pn_epoch_gate_info(gate_id, &out)`**: populates `PnEpochGateInfo` (`id`, `subsystem`, `epoch`, `old_default`, `retired`).

| ID | `PnEpochGateId` | Subsystem | Epoch | Old default | Hold bit (`1ULL << ID`) | Controlled behavior |
|---:|---|---|---:|---:|---|---|
| 1 | `VkImgDeclRemake` | `Vulkan` | 1 | `0` | `1ULL << 1` | Declarative image remake (`DM_VK_IMG_DECL_REMAKE`) |
| 2 | `VkImgDead` | `Vulkan` | 2 | `0` | `1ULL << 2` | Dead GPU-written image sweep (`DM_VK_IMG_DEAD`) |
| 3 | `VkTexLingerFresh` | `Vulkan` | 2 | `0` | `1ULL << 3` | Fresh-frame render-target lingering (`DM_VK_TEX_LINGER_FRESH`) |
| 4 | `VkImgGpuOnce` | `Vulkan` | 3 | `0` | `1ULL << 4` | Single-upload GPU-once image residency (`DM_VK_IMG_GPU_ONCE`) |
| 5 | `VkChunkBaseline600` | `Vulkan` | 4 | `150` | `1ULL << 5` | 600-draw chunking baseline instead of 150-draw split thrash |
| 6 | `VkUbwcEnabled` | `Vulkan` | 4 | `0` | `1ULL << 6` | Preserve Adreno UBWC compression by default |
| 7 | `NvnDropPoolFtOnFinalize` | `Nvn` | 4 | `0` | `1ULL << 7` | Release `g_ft` entries in `nvnMemoryPoolFinalize` |
| 8 | `NvnAsyncCmdWorker` | `Nvn` | 4 | `0` | `1ULL << 8` | Offload NVN command replay onto dedicated worker ring |
| 9 | `HostPowerAwareSpinFutex` | `Host` | 4 | `0` | `1ULL << 9` | Tiered spin-to-futex wait budget replacing hot busy-waits |
| 10 | `HostCoopZeroIdle` | `Host` | 4 | `0` | `1ULL << 10` | Zero-idle-cost co-op gating in single-player runs |
| 11 | `HostAudioOwnClock` | `Host` | 4 | `0` | `1ULL << 11` | Default `own` audio clock follower |
| 12 | `PackerTargetedShaderSplit` | `Packer` | 4 | `0` | `1ULL << 12` | Targeted shader split for registered build manifests |
| 13 | `PackerRewriterSpinWait` | `Packer` | 4 | `0` | `1ULL << 13` | Low-power `dm_spin_wait` ARM64 rewriter lowering |
| 14 | `VkReupSame` | `Vulkan` | 3 | `0` | `1ULL << 14` | Skip re-uploading unchanged written texture ranges (`DM_VK_REUP_SAME`) |
| 15 | `VkUbInc` | `Vulkan` | 3 | `0` | `1ULL << 15` | Incremental uniform-buffer shadows (`DM_VK_UB_INC`) |
| 16 | `VkQuadDeriv` | `Vulkan` | 4 | `0` | `1ULL << 16` | Quad shuffles through fine derivatives where the fragment stage runs as one lane (`DM_VK_QUAD_DERIV`) |
| 17 | `VkUploadFinite` | `Vulkan` | 4 | `0` | `1ULL << 17` | Non-finite texels of float textures uploaded from guest storage go in as 0 (`DM_VK_UPLOAD_FINITE`) |

### O(1) gate evaluation and `.pnk` pins

A `.pnk` kit declares `engine_baseline` and optional per-gate `engine_holds` bitmasks (`u64` via `pn_epoch_hold_bit(gate_id)`). `pn_epoch_active(baseline, gate_id, holds_mask)` resolves any gate in O(1) time without allocations or string comparisons:

1. If `gate_id` is invalid (`0` or `> 16`), return `false` safely without undefined behavior.
2. If `gate.retired || gate.epoch <= PN_EPOCH_FLOOR`, return `true` (legacy fallback paths are deleted).
3. If `(holds_mask & (1u64 << gate_id)) != 0`, return `false` (explicit kit hold preserves legacy behavior).
4. Otherwise return `baseline >= gate.epoch`.

During startup, `PnEngineConfig::apply_epoch_gates()` materializes these gates directly into typed policy fields (for example, `gpu.chunk_draws` resolves to `600` when `VkChunkBaseline600` is active and `150` when held or below epoch 4; `host.thread_pacing` resolves to `PowerSave` under `HostPowerAwareSpinFutex` and `Balanced` otherwise).

### Exported C99 FFI summary (`pn_engine_config.h`)

| FFI group | Exported functions | Role |
|---|---|---|
| Startup & defaults | `pn_engine_config_from_env`, `pn_engine_config_default`, `pn_engine_config_for_baseline`, `pn_engine_config_is_zero_idle_cost`, `pn_launch_session_default` | Build immutable startup snapshots and default launch contexts |
| Live controls | `pn_live_controls_init`, `pn_live_controls_from_env`, `pn_live_controls_sync_env`, `pn_live_controls_apply_kv`, `pn_live_controls_debug_flags`, `pn_live_controls_generation` | Initialize, synchronize, and query the 920-byte `PnLiveControls` atomically |
| Epoch gates | `pn_epoch_active`, `pn_epoch_floor`, `pn_epoch_current`, `pn_epoch_hold_bit`, `pn_epoch_window_status`, `pn_epoch_gate_info` | Evaluate compatibility gates and inspect `[F .. E]` window metadata |
| String table & auto | `pn_rt_config_str`, `pn_rt_config_str_or`, `pn_rt_config_live_str`, `pn_rt_config_set_live_str`, `pn_rt_config_auto_key_is_set` | Resolve startup/live `PnConfigStrId` slots and `AUTO_ENV_KEYS` mask |
| Pre-init helpers | `pn_rt_config_selftest_frames_env`, `pn_rt_config_red_repeat_env`, `pn_rt_config_force_no_null_desc_env`, `pn_rt_config_lsfg_env`, `pn_rt_config_hal_force_flags_env`, `pn_rt_config_fd_alias_env`, `pn_rt_config_thermal_cap_env` | Early surface/HAL/perf lookups without latching global state |

## Contributor workflow: adding a new config key

Adding or modifying any runtime switch follows six deterministic steps:

1. **Classify the key in `crates/rt-config`**:
   - Startup policy or domain knob: add a typed field to `crates/rt-config/src/policy.rs` or the appropriate Vulkan sub-struct in `crates/rt-config/src/vulkan.rs`, and wire environment/`runtime.toml` parsing in `parse.rs`.
   - Live-mutable control: add an atomic field to `PnLiveControls` in `crates/rt-config/src/live.rs` (keeping `AtomicU64` before `AtomicU32`/`AtomicI32` before `AtomicBool` for a hole-free layout), update `ALL_LIVE_KEYS`, implement parsing in `apply_kv()`, and map any quick-menu special handling in `rt-vk-backend diag/host/live.rs`.
   - String value: add an entry to `PnConfigStrId` in `crates/rt-config/src/strings.rs` (incrementing `CONFIG_STR_COUNT` and updating `is_live()` if mutable via `DM_CTL`).
   - Behavior-changing default flip: register a new `PnEpochGateId` in `crates/rt-config/src/epochs.rs`, bump `PN_EPOCH_CURRENT`, and map it in `PnEngineConfig::apply_epoch_gates()`.
2. **Register in `env_switches.tsv`**: add the switch's `name`, `class` (`player`, `path`, `switch`, `diagnostic`, or `test`), and one-line `meaning` (plus `epoch`, `old_default`, and `retire_by` if gated) in [env_switches.tsv](../../reference/env_switches.tsv), then run `python3 packer/env_switches.py --check`.
3. **Regenerate `pn_engine_config.h` with `cbindgen`**: update `crates/rt-config/cbindgen.toml` if new top-level types or constants are exported, and regenerate [engine/include/pn_engine_config.h](../../../engine/include/pn_engine_config.h) (`cbindgen --config crates/rt-config/cbindgen.toml --crate rt-config crates/rt-config > engine/include/pn_engine_config.h`). Never hand-edit the generated header; `checked_in_header_matches_cbindgen` in `crates/rt-config/src/lib.rs` fails CI if the header drifts.
4. **Normalize line endings**: verify `pn_engine_config.h` and changed files use pure LF (`\n`, zero `\r`).
5. **Consume via typed C/Rust APIs**: read startup fields through `vka_rt_cfg()`, live atomics through `vka_rt_live()`, strings through `vka_rt_str()`, and gates through `vka_rt_epoch_active()` (adding a `PN_HAS_RT_CONFIG=0` fallback if compiled in standalone targets). Never introduce raw `getenv()`, `std::env::var*`, or `VKA_ENV*` calls in `crates/rt-*` (outside `rt-config`), under `engine/gfx/` or `engine/host/`, or in any file listed in `MIGRATED_C_FILES`.
6. **Verify locally**: run the config crate tests, hot-path env guardrail, and HAL/runtime migration suite:

```sh
cargo test --manifest-path crates/Cargo.toml --locked -p rt-config
python3 scripts/check_no_hotpath_env.py
python3 -m unittest tests.test_hal_rt_migration
```

## Related chapters

- [README.md](README.md): Master core architecture overview, workspace layout, and `cbindgen` ABIs
- [thermals-and-efficiency.md](thermals-and-efficiency.md): Thermal forensics, tile-GPU efficiency, `PN_GPU_FLOOR_BEAT=0` clock discipline, and live 5-second adaptive scaling built on `PnEngineConfig`
- [core-kit-contract.md](core-kit-contract.md): `.pnk` `profile/runtime.toml` schema, engine-family presets, and baseline promotion rules
- [kit-controls.md](kit-controls.md): Declarative kit controls and device rules layered on `PnEngineConfig` and `PnLiveControls`
- [official-turnip-driver.md](official-turnip-driver.md): Official Turnip driver defaults, `TU_OQ_WFI` override precedence, and validation plan
- [ci-and-governance.md](ci-and-governance.md): CI workflows, `check_no_hotpath_env.py`, and architecture ratchets

Central runtime configuration, lock-free live controls, and Universal Epoch Gates were designed and built by [davdxpx](https://github.com/davdxpx) (**Co-Lead & Chief Architect**), building on upstream runtime, Vulkan control, and default-gate foundations by [igawa6](https://github.com/igawa6).
