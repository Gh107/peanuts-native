# Thermal Efficiency, Power Discipline, and Zero-Idle Cost

Native ARM64 execution gives Peanuts Native a structural wattage advantage over JIT translation because guest CPU instructions run directly on the phone's silicon. Keeping that thermal advantage requires eliminating engine-layer waste across CPU hot paths, tile-based GPU bandwidth, thread spinning, GPU clock pinning, and idle background services.

```text
  PnEngineConfig Defaults (rt-config + peanuts_gpufloor.c + rt-companion)
    |
    +--> GPU Clock Floor: PnGpuFloorPolicy::Off (PN_GPU_FLOOR_BEAT = 0)
    |      Light scenes & menus stay unpinned; kernel scales clocks naturally
    |
    +--> GPU Render Policy: VkChunkBaseline600 (600 draws/chunk) + VkUbwcEnabled
    |      Minimizes GMEM/AFBC tile-buffer flushes to LPDDR5
    |
    +--> Host Pacing & Memory: HostPowerAwareSpinFutex + NvnDropPoolFtOnFinalize
    |      Bounded spin-to-futex waits + immediate g_ft release on pool finalize
    |
    +--> Zero-Idle Subsystems: pn_engine_config_is_zero_idle_cost()
           coop, companion, online, cheats, mods, overlay, shader_watch = false
           -> 0 polling threads, 0 per-frame overhead when inactive
```

## Five sources of thermal waste on mobile SoCs

1. **Hot-path lookup overhead**: evaluating raw `getenv()` strings and per-game workarounds on thousands of draw calls per frame keeps prime and gold CPU cores at high frequencies where dynamic power scales with voltage squared times frequency.
2. **Tile-GPU cache thrashing**: mobile Adreno (GMEM) and ARM Mali (tile buffer, AFBC) are Tile-Based Renderers. Splitting render passes prematurely, inserting global pipeline barriers, or disabling compression triggers extra LPDDR5 bandwidth on every frame.
3. **Unbounded object lifetime**: deferred freeing of finalized memory pools and unindexed textures inflates RSS until Android's `lmkd` / `kswapd` and internal eviction sweeps stall frames and trigger thermal throttling.
4. **Busy-wait CPU spinning**: long tight loops waiting on synchronization primitives burn full core wattage while doing zero rendering work.
5. **Always-on idle features and GPU clock pinning**: polling companion/networking hooks when unused or firing continuous kernel clock-floor heartbeats keeps SoC clocks elevated during light menus and low-load scenes.

## Implemented thermal and zero-idle controls

### GPU clock floor discipline (`PN_GPU_FLOOR_BEAT=0`)

`engine/peanuts/peanuts_gpufloor.c` configures the KGSL kernel clock-floor beat off by default (`PN_GPU_FLOOR_BEAT=0`) via `vka_rt_config_gpu_floor_beat_default()` and `PnGpuFloorPolicy::Off`. Periodic `CP_NOP` kernel constraint beats only run when explicitly enabled via `FixedPct` clock-floor policy, preventing sustained heat buildup in menus and light gameplay.

### Power and zero-idle config invariants (`crates/rt-config`)

`pn_engine_config_default()` enforces cool defaults verified by unit tests in `crates/rt-config`:

- **Power policy (`PnPowerPolicyConfig`)**: `gpu_floor = PnGpuFloorPolicy::Off`, `gpu_floor_pct = 0`, `adpf = PnAdpfPolicy::HintOnly`, `thermal_cap_30fps = false`.
- **Render defaults (`PnGpuPolicyConfig`)**: `chunk_draws = 600`, `chunk_pass_draws = 600`, and `ubwc_enabled = true` via `VkChunkBaseline600` and `VkUbwcEnabled`.
- **Zero-idle features (`PnActiveFeatures`)**: `coop_active`, `companion_active`, `online_active`, `cheats_active`, `mods_active`, `overlay_active`, `shader_watch_active`, and `framegen_active` all default to `false`, checked by `pn_engine_config_is_zero_idle_cost()`.
- **Companion gate**: `pn_companion_is_active()` returns `0` when no extension is registered, so `pn_companion_tick_zero_idle()` returns immediately without allocating threads or locking host state ([companion-and-extensions.md](companion-and-extensions.md)).
- **Audio & NVN pool hygiene**: `HostPowerAwareSpinFutex`, `HostCoopZeroIdle`, `HostAudioOwnClock`, and `NvnDropPoolFtOnFinalize` eliminate spinning hot waits and `g_ft` table growth when `nvnMemoryPoolFinalize` runs.

### Frame-generation memory and barrier efficiency (`crates/rt-framegen`)

When frame generation is active, `SlabPlanner` bounds intermediate buffers inside `MAX_SLABS = 16` pooled slabs (`LSFG_SLAB_BYTES = 16 MiB`), `VkPipelineCache` preserves compiled compute pipelines across resolution changes, and `lsfg_chain_prepare_input` transitions sampled inputs to `VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL` via scoped barriers so Adreno UBWC and Mali AFBC stay active ([frame-generation.md](frame-generation.md)).

### Live thermal and memory-pressure scaling (`vka_perf.c`, `vka_hal.c`, `vka_tex.c`)

To avoid sustained thermal throttling and allocator thrashing during long sessions, `vka_perf.c` emits a 5-second telemetry tick that drives `pn_hal_adapt_step`:

- Scales LSFG optical-flow budget down smoothly (`65 -> 55 -> 42`) and pauses frame generation on Critical thermal/RAM pressure without destroying swapchain state ([frame-generation.md](frame-generation.md))
- Applies Adaptive-HAL image cache ceilings (`LowMem` 512 MiB, `MidRange` 768 MiB normal / 512 MiB under pressure, `HighEnd` uncapped normal / 1024 MiB under pressure) inside `vka_texlimit.h` / `vka_tex.c`, protecting the active 8-frame `ws_bytes` working set

## Measured device verification

- **Controlled GPU clock-floor bisect (AYN Thor, Android 13)**: setting `PN_GPU_FLOOR_BEAT=0` on Super Mario Odyssey reduced sustained battery power draw from `3.65 W` down to `2.58 to 2.71 W` while maintaining `59.8 FPS` steady pacing.
- **Conformance `perf.soak` power and RSS telemetry (`peanuts-conformance/2`, AYN Thor, `core-0.1.2` commit `b1a76da6d0a9`, 2026-12-14)**:
  - `QualcommStock` (`ExportedAlias`, `bcn_mask=0x7f`): `9/9 PASS`, `334.34 FPS`, `1.975 / 2.991 ms` CPU/GPU, `0.574 W` average power, `+1.461 MiB` RSS delta.
  - `Simulated Mali` (`ShadowBufferPool` v2 + Rust BCn + DummyDesc, `bcn_mask=0x00`): `9/9 PASS`, `333.33 FPS`, `2.019 / 3.000 ms` CPU/GPU, `+0.086 MiB` RSS delta.
- Live image cache ceilings and `ShadowBufferPool` v2 write-protect pacing should similarly curb RSS bloat and CPU stalls on 7 to 8 GB Mali and Xclipse devices, pending community playtest confirmation.

See [conformance.md](conformance.md) for full `peanuts-conformance/2` thermal and power telemetry fields.

Thermal discipline, epoch power controls, and zero-idle cost enforcement were designed and built by [davdxpx](https://github.com/davdxpx), building on upstream runtime work by [igawa6](https://github.com/igawa6).
