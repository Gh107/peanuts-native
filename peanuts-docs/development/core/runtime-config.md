# Central engine config, epoch gates, and zero-idle companion ABI

Peanuts Native centralizes startup options, live UI controls, behavioral compatibility gates, power pacing, and companion extension hooks through `crates/rt-config` and `crates/rt-companion`, keeping hot paths free of repeated environment lookups, background polling, and internal Java reflection.

## Atomic `PnEngineConfig` and `PnLiveControls` (`crates/rt-config`)

`crates/rt-config` replaces scattered C globals and per-draw `getenv()` calls with a typed Rust configuration ABI in [engine/include/pn_engine_config.h](../../../engine/include/pn_engine_config.h), bridged by `vka_rt_config.c`:

- **`PnEngineConfig`**: parsed once at startup via `pn_engine_config_from_env()` before entering any render, shader, or audio loop.
- **`PnLiveControls`**: a compact 120-byte atomic snapshot using `PN_ATOMIC(uint32_t)` / `PN_ATOMIC(bool)` and a monotonic `generation` counter (`vka_ctl.c`). Live UI changes update the atomic controls directly without re-scanning environment strings.
- **`scripts/check_no_hotpath_env.py`**: CI guardrail enforcing that migrated and frozen C runtime files do not introduce raw `getenv()` calls inside hot paths.

## Universal Epoch Gates

Behavioral fixes and engine compatibility toggles are versioned through `PnEpochGateId` entries across four `PnEpochSubsystem` domains (`Vulkan`, `Nvn`, `Host`, `Packer`), bounded by `PN_EPOCH_FLOOR = 0` and `PN_EPOCH_CURRENT = 4`:

- 13 numbered `PnEpochGateId` gates allow game profiles or `.pnk` runtime overrides (`holds_mask`) to pin specific subsystems at a known baseline epoch without introducing per-fix environment variables.
- `pn_epoch_active(baseline, gate_id, holds_mask)` evaluates gate state in constant time from the pre-parsed `PnEngineConfig`.

## GPU clock floor beat (`PN_GPU_FLOOR_BEAT`)

`engine/peanuts/peanuts_gpufloor.c` defaults `PN_GPU_FLOOR_BEAT` to `0` (`env_int("PN_GPU_FLOOR_BEAT", 0)`), and `vka_rt_config_gpu_floor_beat_default()` returns `0` unless explicit `FixedPct` GPU clock floor control is active. This avoids locking GPU clocks at peak frequencies during light scenes or menu idling.

## Zero-idle companion extension ABI (`crates/rt-companion`)

`crates/rt-companion` defines `PnCoreHostApi` (`PN_CORE_HOST_API_VERSION_1`) and `PnRuntimeExtension` (`PN_COMPANION_MAX_EXTENSIONS = 32`) in [engine/include/pn_core_host_api.h](../../../engine/include/pn_core_host_api.h):

- Explicit host callbacks (`mem_read`, `mem_write`, `log_line`, `frame_count`, `battery_pct`, `romfs_exists`) isolate companion extensions from internal core state.
- `pn_companion_is_active()` and `pn_companion_tick_zero_idle()` short-circuit immediately when no extension is loaded, avoiding per-frame CPU work and background polling threads while inactive.

## Static Java dispatch without internal reflection

`scripts/check_no_internal_reflection.py` prohibits internal `Class.forName` lookups across `dev.peanuts.*` and `dev.nxnative.*` Java sources so launcher packages bind through compile-time typed references instead of runtime reflection.

Central engine config, universal epoch gates, and companion host ABI design were built by [davdxpx](https://github.com/davdxpx), building on upstream runtime and companion work by [igawa6](https://github.com/igawa6).
