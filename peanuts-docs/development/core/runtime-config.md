# Runtime Configuration, Epoch Gates, and Zero-Idle Companion ABI

Peanuts Native consolidates startup policy parsing, live UI controls, cross-subsystem compatibility gates, power pacing, companion extension hosting, and static Java dispatch behind `crates/rt-config`, `crates/rt-companion`, and CI static-analysis ratchets.

```text
  Startup Env / .pnk profile.bin / User Prefs
                      |
                      v  (parsed once at launch)
  +-------------------------------------------------------------------+
  | crates/rt-config (engine/include/pn_engine_config.h)              |
  | - PnEngineConfig (immutable startup configuration)                |
  | - PnEpochGateId (1..13 across Vulkan, Nvn, Host, Packer)          |
  | - PnLiveControls (120-byte atomic struct + generation counter)    |
  +-------------------+-------------------------------+---------------+
                      |                               |
          O(1) read   |                               | live UI toggle
                      v                               v (vka_ctl.c)
        Hot Draw / Audio / Host Loops          Atomic UI Control Sync
        (zero getenv / VKA_ENV scans)          (replaces env re-scan)

  Companion / Mod Host Startup
                      |
                      v
  +-------------------------------------------------------------------+
  | crates/rt-companion (engine/include/pn_core_host_api.h)           |
  | - PnCoreHostApi (versioned C host callback table)                 |
  | - PnRuntimeExtension (up to 32 extensions)                        |
  | - pn_companion_is_active() == 0 -> zero tick work, zero threads   |
  +-------------------------------------------------------------------+
```

## Design rationale

Evaluating raw environment strings inside high-frequency render, texture, and audio paths wastes CPU cycles, breaks compiler constant folding, and couples unrelated subsystems through global strings. Similarly, spawning companion worker threads unconditionally or polling runtime state when no extension is loaded creates steady idle overhead across every session.

Moving configuration parsing to process startup, updating live settings through an atomic C struct, gating behavior changes behind numbered cross-subsystem epochs, and guarding companion hooks behind an explicit extension table keeps hot paths predictable and idle features at zero cost.

## Atomic `PnEngineConfig` and `PnLiveControls` (`crates/rt-config`)

`crates/rt-config` publishes [engine/include/pn_engine_config.h](../../../engine/include/pn_engine_config.h), bridged into `engine/gfx/vk_android/` by `vka_rt_config.c` and `vka_ctl.c`:

- **Single startup parse (`PnEngineConfig`)**: `pn_engine_config_from_env()` resolves startup options and `.pnk` policy overrides once before render or audio loops begin execution.
- **120-byte atomic `PnLiveControls`**: live in-game toggles (upscaler, sharpness, CRT mode, dynamic resolution limits, frame generation multiplier/target/flow, HUD overlay switches, spin budget, and audio sync) sit in aligned `PN_ATOMIC(uint32_t)` / `PN_ATOMIC(bool)` fields paired with a monotonic `generation` counter synced by `vka_ctl.c`.
- **Hot-path env guardrail (`scripts/check_no_hotpath_env.py`)**: fails CI if raw `getenv()`, `std::env::var*`, or `VKA_ENV*` calls appear inside `crates/rt-*` (outside `crates/rt-config`) or any migrated C file registered in `MIGRATED_C_FILES`.

## Universal Epoch Gates

Rather than inventing ad-hoc boolean flags for behavioral changes, compatibility behavior is indexed by explicit `PnEpochGateId` entries across all four `PnEpochSubsystem` domains (`Vulkan`, `Nvn`, `Host`, `Packer`), within the `[PN_EPOCH_FLOOR = 0 .. PN_EPOCH_CURRENT = 4]` window:

| Epoch | Subsystem | Gate ID (`PnEpochGateId`) | Controlled behavior |
|---|---|---|---|
| `1` | `Vulkan` | `VkImgDeclRemake` | Declarative image remake (`DM_VK_IMG_DECL_REMAKE`) |
| `2` | `Vulkan` | `VkImgDead` | Dead image sweep (`DM_VK_IMG_DEAD`) |
| `2` | `Vulkan` | `VkTexLingerFresh` | Fresh-frame render-target lingering (`DM_VK_TEX_LINGER_FRESH`) |
| `3` | `Vulkan` | `VkImgGpuOnce` | Single-upload GPU-once image residency (`DM_VK_IMG_GPU_ONCE`) |
| `4` | `Vulkan` | `VkChunkBaseline600` | 600-draw chunking baseline instead of 150-draw split |
| `4` | `Vulkan` | `VkUbwcEnabled` | Preserve Adreno UBWC compression by default |
| `4` | `Nvn` | `NvnDropPoolFtOnFinalize` | Release `g_ft` entries on `nvnMemoryPoolFinalize` |
| `4` | `Nvn` | `NvnAsyncCmdWorker` | Offload NVN command replay onto worker ring |
| `4` | `Host` | `HostPowerAwareSpinFutex` | Tiered spin-to-futex wait budget replacing busy-wait loops |
| `4` | `Host` | `HostCoopZeroIdle` | Zero-idle-cost co-op gating in single-player sessions |
| `4` | `Host` | `HostAudioOwnClock` | Default `own` audio clock follower |
| `4` | `Packer` | `PackerTargetedShaderSplit` | Targeted shader split for registered build manifests |
| `4` | `Packer` | `PackerRewriterSpinWait` | Low-power `dm_spin_wait` rewriter lowering |

A `.pnk` kit declares its tested `engine_baseline` plus optional per-gate `engine_holds` bitmasks (`u64`), evaluated in O(1) time by `pn_epoch_active(baseline, gate_id, holds_mask)`.

## GPU clock floor discipline (`PN_GPU_FLOOR_BEAT`)

`engine/peanuts/peanuts_gpufloor.c` sets the default clock-floor heartbeat `PN_GPU_FLOOR_BEAT` to `0` via `vka_rt_config_gpu_floor_beat_default()`, enabling periodic GPU floor beats only when explicit `FixedPct` clock-floor pacing is selected. Leaving light scenes and menus unpinned avoids unnecessary SoC power draw and sustained heat buildup.

## Zero-idle companion extension ABI (`crates/rt-companion`)

`crates/rt-companion` publishes `PnCoreHostApi` (`PN_CORE_HOST_API_VERSION_1`) and `PnRuntimeExtension` (`PN_COMPANION_MAX_EXTENSIONS = 32`) in [engine/include/pn_core_host_api.h](../../../engine/include/pn_core_host_api.h):

- **Explicit host callback table**: `mem_read`, `mem_write`, `log_line`, `frame_count`, `battery_pct`, and `romfs_exists` give companions and runtime extensions audited read/write access without touching private core symbols.
- **Strict zero-idle guard**: `engine/peanuts/peanuts.c` and `peanuts_services.c` check `pn_companion_is_active()` before ticking (`pn_companion_tick_zero_idle`). When no companion or extension is registered, zero worker threads are spawned and zero per-frame tick work runs.
- **Declarative `.pnk` anchors**: `crates/rt-companion` parses `anchors.toml` definitions (`MAX_ANCHOR_NAME_LEN = 64`, `MAX_POINTER_CHAIN_LEN = 8`, `MAX_ANCHOR_OFFSET = 1 GiB`) under strict bounds checking.

## Static Java dispatch without internal reflection

`scripts/check_no_internal_reflection.py` scans all Java sources under `dev.peanuts.*` and `dev.nxnative.*` (outside isolated fixture stubs) and forbids internal `Class.forName` lookups, enforcing compile-time typed dispatch across launcher, build service, UI, and settings packages.

Central engine configuration, epoch gates, and companion ABI design were built by [davdxpx](https://github.com/davdxpx), building on upstream runtime and companion work by [igawa6](https://github.com/igawa6).
