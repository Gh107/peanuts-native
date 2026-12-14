# Runtime Configuration and Universal Epoch Gates

Peanuts Native consolidates startup policy parsing, typed runtime structs, live UI controls, string table lookups, and cross-subsystem compatibility gates behind `crates/rt-config` and [engine/include/pn_engine_config.h](../../../engine/include/pn_engine_config.h), enforced by CI static-analysis ratchets.

```text
  Startup Env / .pnk profile.bin / User Prefs
                      |
                      v  (parsed once at launch)
  +-------------------------------------------------------------------+
  | crates/rt-config (engine/include/pn_engine_config.h)              |
  | - PnEngineConfig (immutable startup configuration + 8 sub-structs)|
  | - PnEpochGateId (1..13 across Vulkan, Nvn, Host, Packer)          |
  | - PnLiveControls (120-byte atomic struct + 210 live keys)         |
  | - PnConfigStrTable (46 pre-cached string slots)                   |
  +-------------------+-------------------------------+---------------+
                      |                               |
          O(1) read   |                               | live UI toggle
                      v                               v (vka_ctl.c)
        Hot Draw / Audio / Host Loops          Atomic UI Control Sync
        (zero getenv / VKA_ENV scans)          (replaces env re-scan)
```

## Design rationale

Evaluating raw environment strings inside high-frequency render, texture, and audio paths wastes CPU cycles, prevents compiler constant folding, and couples unrelated subsystems through global process state. Consolidating configuration resolution into process startup and a single typed C99 ABI eliminates scattered `getenv()` calls while keeping live controls thread-safe and lock-free.

## Typed startup config (`PnEngineConfig`) and Vulkan sub-structs

`crates/rt-config` publishes [engine/include/pn_engine_config.h](../../../engine/include/pn_engine_config.h), bridged into `engine/gfx/vk_android/` by `vka_rt_config.c`:

- **Single startup parse (`pn_engine_config_from_env`)**: resolves engine family (`PnEngineFamily`), 15 typed policy enums (`policies.rs`), active-feature flags (`PnActiveFeatures`), power/thermal policies (`PnPowerPolicyConfig`), and `.pnk` baseline overrides once at initialization.
- **Typed Vulkan domain sub-structs (`vulkan.rs`)**: `PnVulkanDevConfig`, `PnPresentConfig`, `PnPsoConfig`, `PnDrawConfig`, `PnTexConfig`, `PnExecConfig`, `PnMemConfig`, and `PnShaderConfig` replace raw string/integer env reads across device setup, command execution, memory aliasing, pipeline caching, draw replay, shader translation, and presentation.
- **Pre-cached string table (`PnConfigStrTable`)**: `CONFIG_STR_COUNT = 46` (`PnConfigStrId`) resolves file paths, dump names, and debug filters once at startup (`pn_rt_config_str`, `pn_rt_config_str_or`, `pn_rt_config_live_str`, `pn_rt_config_set_live_str`).
- **Pre-init non-latching helpers**: seven dedicated FFI helpers (`pn_rt_config_fd_alias_env`, `pn_rt_config_force_no_null_desc_env`, `pn_rt_config_hal_force_flags_env`, `pn_rt_config_lsfg_env`, `pn_rt_config_red_repeat_env`, `pn_rt_config_selftest_frames_env`, `pn_rt_config_thermal_cap_env`) handle isolated early-init and diagnostic queries cleanly without raw `getenv()` in hot code.

## Atomic `PnLiveControls` (`vka_ctl.c`)

Live in-game settings (upscaler mode, sharpness, CRT mode, dynamic resolution limits, frame generation multiplier/target/flow, HUD overlay switches, spin budget, GPU floor beat, and audio sync) sit in the aligned 120-byte `PnLiveControls` struct using `PN_ATOMIC(uint32_t)` and `PN_ATOMIC(bool)` fields paired with a monotonic `generation` counter.

`vka_ctl.c` synchronizes UI updates across **210 registered keys** (`ALL_LIVE_KEYS`) via `pn_live_controls_apply_kv` and updates the typed 64-bit debug mask (`PN_DBG_*`, covering diagnostic flags from `PN_DBG_BOOT_PROF` to `PN_DBG_PARTLOG`) without locking draw threads.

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

## Hot-path `getenv()` guardrail (`check_no_hotpath_env.py`)

`scripts/check_no_hotpath_env.py` scans all Rust runtime crates under `crates/rt-*` (outside `crates/rt-config`) and every migrated C/H source registered in `MIGRATED_C_FILES`, failing CI on any raw `getenv()`, `secure_getenv()`, `std::env::var*`, or `VKA_ENV*` call.

As of commit `31c9beddd` (2026-12-14), **39 Vulkan C/H files** (covering device setup, presentation, pipeline compilation, draw replay, texture management, execution, encoders, barriers, profiling, memory/sparse/tbuf/imgmem/fd-alias, shaders, diagnostics, frame generation, HAL, upscalers, workers, and guest glue) and **12 Rust crates** (`51` files total) are locked with zero violations. Only intentional bootstrap or standalone CLI boundaries remain outside `MIGRATED_C_FILES` (`vka_ctl.c`, `vka_driver.c`, `vka_conformance.c`, `vka_replay.c`).

For thermal discipline built on `PnEngineConfig`, see [thermals-and-efficiency.md](thermals-and-efficiency.md). For modular companion hosting and static Java dispatch, see [companion-and-extensions.md](companion-and-extensions.md).

Central engine configuration and epoch gate architecture were designed and built by [davdxpx](https://github.com/davdxpx), building on upstream runtime and control work by [igawa6](https://github.com/igawa6).
