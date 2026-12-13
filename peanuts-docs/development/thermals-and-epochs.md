# Central engine config, universal epoch gates, and thermal controls

Between 0.1.5 and later releases, heavy games saw peak device temperatures rise from roughly 45 C to around 68 C during play on mobile hardware. Core v2 eliminates the four root causes through `crates/rt-config`, `crates/rt-companion`, and strict CI guardrails.

## Root causes of thermal regression

1. **Hot-path `getenv()` scans**: `VKA_ENV` and scattered `getenv()` calls polled environment variables inside per-draw and render-loop functions.
2. **Unconditional GPU clock floor pings**: `peanuts_gpufloor.c` issued frequent KGSL clock-floor beats by default even when dynamic boost or normal pacing was selected.
3. **Eager companion polling**: companion and co-op hooks incurred per-frame overhead even when no companion extension was loaded or active.
4. **Internal reflection churn**: 94 internal `Class.forName` reflection sites across Java app packages added startup and per-frame dispatch overhead.

## Atomic `PnEngineConfig` and `PnLiveControls` (`crates/rt-config`)

`crates/rt-config` replaces scattered C globals and hot-path `getenv()` calls with a typed Rust configuration ABI in [engine/include/pn_engine_config.h](../../engine/include/pn_engine_config.h), bridged by `vka_rt_config.c`:

- **`PnEngineConfig`**: initialized once at startup via `pn_engine_config_from_env()` before entering any render or audio hot path.
- **`PnLiveControls`**: a compact 120-byte atomic snapshot using `PN_ATOMIC(uint32_t)` / `PN_ATOMIC(bool)` and a monotonic `generation` counter (replacing legacy `vka_env_gen`). Live UI changes update the atomic controls directly without re-scanning environment strings.
- **`scripts/check_no_hotpath_env.py`**: CI check that fails if new raw `getenv()` calls appear inside frozen or hot-path C runtime files.

## Universal Epoch Gates

Runtime fixes and behavioral toggles are gated cleanly through versioned `PnEpochGateId` entries across four `PnEpochSubsystem` domains (`Vulkan`, `Nvn`, `Host`, `Packer`), with `PN_EPOCH_FLOOR = 0` and `PN_EPOCH_CURRENT = 4`:

- 13 numbered `PnEpochGateId` gates allow game profiles or runtime overrides (`holds_mask`) to hold specific subsystems at a known baseline epoch without spawning ad-hoc boolean env vars.
- `pn_epoch_active(baseline, gate_id, holds_mask)` evaluates gate state in constant time from the pre-parsed `PnEngineConfig`.

## GPU clock floor beat (`PN_GPU_FLOOR_BEAT`)

`engine/peanuts/peanuts_gpufloor.c` now defaults `PN_GPU_FLOOR_BEAT` to `0` (`env_int("PN_GPU_FLOOR_BEAT", 0)`), and `vka_rt_config_gpu_floor_beat_default()` returns `0` unless explicit `FixedPct` GPU clock floor control is enabled. This avoids keeping the GPU locked near peak clocks during light scenes or menu idling.

## Zero-idle-cost companion ABI (`crates/rt-companion`)

`crates/rt-companion` defines `PnCoreHostApi` (`PN_CORE_HOST_API_VERSION_1`) and `PnRuntimeExtension` (`PN_COMPANION_MAX_EXTENSIONS = 32`) in [engine/include/pn_core_host_api.h](../../engine/include/pn_core_host_api.h):

- Host callbacks (`mem_read`, `mem_write`, `log_line`, `frame_count`, `battery_pct`, `romfs_exists`) are passed explicitly to registered companion extensions.
- `pn_companion_is_active()` and `pn_companion_tick_zero_idle()` short-circuit immediately when zero extensions are loaded, incurring zero idle CPU work and spawning zero background polling threads.

## Removal of internal Java reflection

Commit-level cleanup paired with `scripts/check_no_internal_reflection.py` removed 94 internal `Class.forName` lookups across 40 `dev.peanuts.*` and `dev.nxnative.*` Java source files in favor of direct typed package references, and CI blocks reintroducing internal reflection.

Central engine config, universal epoch gates, and thermal controls were designed and built by [davdxpx](https://github.com/davdxpx), building on upstream runtime and companion work by [igawa6](https://github.com/igawa6).
