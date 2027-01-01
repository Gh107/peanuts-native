# Thermal Efficiency, Power Discipline, and Zero-Idle Cost

Native ARM64 execution gives Peanuts Native a structural power advantage over JIT translation because guest CPU instructions execute directly on mobile silicon rather than spending 4 to 8 W translating blocks on prime cores. Preserving that thermal margin requires eliminating engine-layer waste across CPU hot paths, tile-based GPU memory traffic, object retention, synchronization spin loops, GPU clock pinning, and idle background services.

```text
  PnEngineConfig Cool Defaults (rt-config + rt-gpu-hal + rt-companion)
    |
    +--> Clock Discipline: PnGpuFloorPolicy::Off (PN_GPU_FLOOR_BEAT = 0)
    |      Menus & normal scenes scale via kernel DCVS / ADPF work durations
    |
    +--> Tile-GPU Locality: VkChunkBaseline600 (600 draws/chunk) + VkUbwcEnabled
    |      Preserves Adreno GMEM / UBWC & Mali AFBC / TE, cuts LPDDR5 traffic
    |
    +--> Pool & Cache Hygiene: NvnDropPoolFtOnFinalize + VkImgDead + rt-texture texlimit.rs
    |      Drops stale g_ft & dead GPU targets, guards 8-frame ws_bytes
    |
    +--> Power-Aware Pacing: HostPowerAwareSpinFutex (25 us wfe -> FUTEX_WAIT)
    |      Eliminates hot ALU spin-waits + keeps inactive features at 0 threads
    |
    +--> 5s Adaptive Loop: rt-vk-backend diag/host/perf (pn_hal_live_due) -> vka_hal.c -> pn_hal_live_step
           3-tick hysteresis: LSFG flow 65 -> 55 -> 42 -> pause, RAM cap scaling
```

## Mobile SoC power physics

Dynamic CMOS switching power on mobile CPU and GPU clusters follows the fundamental relation:

$$P_{\text{dyn}} \propto C \cdot V^2 \cdot f$$

Because mobile DVFS operating-performance points (OPPs) raise supply voltage `V` alongside clock frequency `f`, dynamic power grows super-linearly (roughly cubically near peak OPP) whenever CPU prime/gold cores (2.8 to 3.2 GHz) or mobile GPUs are held at top clocks. Pushing a 60 FPS title unnecessarily from mid-tier clocks to peak OPP can double SoC wattage and drive handheld skin and SoC temperatures across the thermal throttling cliff within 5 to 8 minutes.

Memory-bus transfers add a second major heat term. Off-chip LPDDR5 reads and writes consume orders of magnitude more energy per byte than on-chip SRAM tile memory. On a native ARM64 runtime where guest instruction execution itself is inexpensive, sustained temperature spikes come overwhelmingly from engine-layer work that prevents CPU C-state entry, flushes on-chip tile buffers to LPDDR5, or pins GPU clocks above actual rendering demand.

## Thermal forensics: `v0.1.5` (~45 C) to `0.2.x` (~68 C)

On `v0.1.5-1` (`04cad56b9`), *Super Mario Odyssey* ran on Snapdragon 8 Gen 2 (AYN Thor, Adreno 740) around **~45 C**. By `0.2.x` (`938f8ac42`), sustained temperatures on the same hardware climbed to **~68 C**, accompanied by community reports of thermal throttling after 5 to 8 minutes (*Luigi's Mansion 3* collapsing from 45 FPS to 15 FPS alongside 4.7 to 9.8 GB RAM growth, *Dragon Ball: Sparking! ZERO* slow-motion, and elevated idle/load temperatures across titles).

Forensic comparison between `v0.1.5-1` and `upstream/dev` isolated **ten ranked suspects** across **five concrete architectural waste sources** behind that +23 C jump:

| Rank | Suspect & commits | Primary locations | Measured mechanism |
|---:|---|---|---|
| 1 | KGSL clock-floor beat (`PN_GPU_FLOOR_BEAT=1`, `abe679e33`, `v0.1.8-1`, `v0.1.10-1`) | `gpu_floor/beat.rs`, `vka_dev.c` | Submits `CP_NOP` every `<= 8 ms` on `KGSL_CONTEXT_PWR_CONSTRAINT`, pinning Adreno 740 to `680 MHz` max OPP (+10 to 15 C alone) |
| 2 | 4x RenderPass & submit splitting (`DM_VK_CHUNK=150`, `CHUNK_PASS=150`, `213133f68`, `0e3f5d8f6`) | `vka_exec.c` (`vka_rp_sub_begin`) | Splits passes every 150 draws instead of 600 with `LOAD_OP_LOAD`: 4x GMEM->DDR flushes and 4x floor beats |
| 3 | Unbounded `gpu_owned` images + `DM_VK_IMG_FAMILY=1` + gated `DM_VK_IMG_DEAD` (`v0.2.0-1`) | `vka_tex.c`, `vka_imgfam.h`, `rt-texture texlimit.rs` | Disables Adreno UBWC (`VK_IMAGE_COMPRESSION_DISABLED_EXT`), while `IMG_DEAD=0` on `baseline < 2` games causes multi-GB growth |
| 4 | Wide SSBO dirty storms (`DM_VK_SB_UNBOUNDED=1` x `DM_VK_SB_GW=1`, `f0d8f7fc0`, `4aef5ae19`) | `vka_draw.c`, `vka_tex.c` | Marks placed-pool tails GPU-written on writable SSBO binds, triggering per-frame texture re-upload storms |
| 5 | `DM_VK_TEX_FOLLOW=1` + missing `g_ft` cleanup (`513d1579f`, `e9988bbb7`) | `hle_nvn.c` (`nvnMemoryPoolFinalize`) | Leaks `g_ft` entries across pool finalizes, slowing `nvnMemoryPoolFlushMappedRange` linear scans |
| 6 | Thor bottom-screen `StatsView` ON by default (`f58d64f1a`, `v0.1.8-1`) | `StatsView.java`, `Overlay.java`, `SocTemp.java` | Draws 30 FPS scrolling graph + 250 ms UI ticks + 1 to 2 s sysfs reads whenever `gpuBusy < 85%` |
| 7 | File-backed shader pools off >= 9 GiB (`DM_MEM_FILEBACK_RAM_GB=9`) + `g_hole` (`2e6f21868`) | `vka_mem.c` | Keeps shader pools in anonymous RSS on 12/16 GB phones and retains unmapped holes until pool finalize |
| 8 | Depth-feedback splits (`1f6823867`), `UBWC_RAWVIEW`, `TILED_WB`, `VIEW_RELIST` | `vka_draw.c`, `vka_tex.c` | Extra RenderPass breaks and compression-disabled raw views raising DDR bandwidth |
| 9 | Always-on `DM_COOP=auto` (`LocalStart.java`), `CS_WARM=1`, `CS_LANE=2`, `DESC_LOCK=1` | `LocalStart.java`, `host_os/coop.rs`, `vka_present.c` | `local_play()` returns `1` on single-player `nn::ldn` games, silently disabling panel-refresh pacing |
| 10 | Larger `BindProgram` (`24 -> 192 B`), 32K sampler table, `sw_*` caches, segment timestamps | `hle_nvn.c`, `vka_pso.c`, `vka_exec.c` | Increases baseline CPU cache footprint and per-draw metadata overhead |

### 1. Hot-path `getenv()` and per-game branching overhead

Legacy `vka_draw.c` (247 reads in `dev`) and `vka_tex.c` (165 reads in `dev`) evaluated workaround switches, format checks, dirty-range scans, and cache sweeps across 1,000 to 4,000 draw calls per frame (60,000 to 240,000 evaluations per second). Similarly, the C beat (`peanuts_gpufloor.c`, now `gpu_floor/beat.rs`) originally called `getenv()` directly on every submission, costing roughly **4% of the replay thread** in *Rhythm Heaven Groove*'s RPG mode (~24 submissions per frame).

Every uncached string lookup, hash probe, and mispredicted workaround branch keeps prime and gold CPU cores pinned at high OPPs (`P ~ C * V^2 * f`). Routing all startup settings into `PnEngineConfig`, atomic live controls into `PnLiveControls`, and diagnostics behind a single `PnDebugConfig::any_active` branch removes hot-path environment parsing completely ([runtime-config.md](runtime-config.md)).

Selecting draw/coherency strategies once at launch further isolates title-specific cost:

- **Lean native path (`LeanNative`)**: titles with GPU-only coherency and native texture formats (such as *Super Mario Odyssey*, *Hollow Knight*, and *Mario Kart 8 Deluxe*) run tight inner draw loops with zero readback scans, zero format-remake checks, and minimal instruction-cache pressure.
- **Coherent readback path (`CoherentReadback`)**: titles requiring selective CPU/GPU terrain or buffer writeback enable dirty-range tracking only for themselves without adding instructions to `LeanNative`.
- **Fallback transcode path (`FallbackTranscode`)**: non-UMA or BCn-emulated GPUs (`ShadowBufferPool` + Rust BC1 to BC7 decoding) isolate staging synchronization and software decode inside `crates/rt-gpu-hal`.

### 2. Tile-Based Renderer cache thrashing (Adreno GMEM / Mali tile buffer)

Switch's Maxwell GPU and desktop GPUs are Immediate-Mode Renderers (IMRs). Mobile GPUs (**Adreno** and **ARM Mali**) are Tile-Based Renderers (TBRs) built around small, ultra-fast on-chip tile buffers (Adreno **GMEM** with **UBWC** bandwidth compression; ARM Mali **Tile Buffer**, **AFBC/AFRC**, and **Transaction Elimination**):

- **4x submission and render-pass splitting (`DM_VK_CHUNK=150`, `DM_VK_CHUNK_PASS=150`)**: `v0.1.7-1` (`213133f68`) and `v0.1.10-1` (`0e3f5d8f6`) lowered draw chunking in `vka_exec.c` from `600` (used in `v0.1.5-1`) to `150` draws. Splitting a logical pass every 150 draws with `VK_ATTACHMENT_LOAD_OP_LOAD` multiplies GMEM-to-LPDDR5 stores and reloads by 4x and quadruples `vkQueueSubmit` and `pn_sched_gpu_floor_beat` triggers.
- **Disabled Adreno UBWC (`DM_VK_IMG_FAMILY=1`, `DM_VK_UBWC_RAWVIEW=1`)**: `vka_imgfam.h` aliased single-sample color targets only when `VK_EXT_image_compression_control` was available while creating views with `VK_IMAGE_COMPRESSION_DISABLED_EXT`, stripping UBWC compression and inflating LPDDR5 bandwidth.
- **Persistent `VK_IMAGE_LAYOUT_GENERAL` and global barriers**: keeping textures permanently in `VK_IMAGE_LAYOUT_GENERAL` with uncoalesced barriers defeats Mali AFBC/AFRC and Transaction Elimination and triggers redundant GMEM resolves.
- **Wide SSBO dirty storms (`DM_VK_SB_UNBOUNDED=1` x `DM_VK_SB_GW=1`)**: widening `bi->range` marked the entire placed-pool tail as GPU-written on writable SSBO binds, triggering per-frame CPU-backed texture re-upload storms (`d5d0f9c63` fixed sized SSBOs on `dev` only, while unsized SSBOs still hit the wide path).

Epoch Gates `VkChunkBaseline600` (restoring 600-draw chunking by default) and `VkUbwcEnabled` restore `v0.1.5-1` tile locality, while `rg.coalesce` preserves `VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL`, scoped barriers, and transient `LOAD_OP_CLEAR` / `STORE_OP_DONT_CARE` attachments ([gpu-hal.md](gpu-hal.md)).

#### Render-pass and barrier controls in the Vulkan replay

- **Chunking & pass keeping (`vka_exec.c`, `vka_draw.c`)**: `live->chunk_draws` (`600` under `VkChunkBaseline600` vs `150` legacy) and `live->chunk_pass_draws` (`600`) prevent premature `vkCmdEndRenderPass` and `vkQueueSubmit` splits inside large scenes, while `live->pass_keep` (`DM_VK_PASS_KEEP`, default `true`) and `live->pass_clears` (`DM_VK_PASS_CLEARS`, default `true`) keep render passes open across compatible target bindings and coalesce guest clears inside the active pass.
- **Scoped and deferred barriers (`live->bar_scoped`, `live->bar_keep`, `live->bar_narrow`)**: adjacent barriers are scoped to exact pipeline stage and access masks rather than emitting `VK_PIPELINE_STAGE_ALL_COMMANDS_BIT` stalls, and `bar_keep` defers intra-pass barriers when no memory write occurred.
- **Transient attachment discipline (`rg.coalesce`)**: depth/stencil targets cleared at pass start and never sampled afterward use `LOAD_OP_CLEAR` + `STORE_OP_DONT_CARE`, avoiding off-chip LPDDR5 depth writes across Adreno GMEM and Mali tile buffers. The `rg.coalesce` conformance scenario verifies that 4 draws interleaved with 3 in-pass barriers remain coalesced inside a single RenderPass.

### 3. Unbounded NVN `g_ft` retention and image cache bloat

Two memory-lifecycle leaks triggered `kswapd` / `lmkd` thrashing and severe frame stalls:

- **Leaked `g_ft` entries in `hle_nvn.c`**: `DM_VK_TEX_FOLLOW=1` records texture-follow metadata in `g_ft`. `nvnMemoryPoolFinalize` cleaned up `fl_drop`, `nvn_dirty_remove_range`, `mtl_pool_del`, and `mtl_alias_drop_pool`, but omitted `g_ft`, leaving stale entries that slowed every `nvnMemoryPoolFlushMappedRange` linear scan and inflated memory overhead.
- **Unreclaimed `gpu_owned` images and anonymous pools**: `gpu_owned` images are excluded from normal cache eviction unless PSI memory-pressure shrinking activates, while `DM_VK_IMG_DEAD` remained `0` for every `baseline < 2` title (including *Luigi's Mansion 3* and *Super Mario Odyssey*). Combined with `DM_MEM_FILEBACK_RAM_GB=9` disabling file-backed shader pools on >= 9 GiB phones and `g_hole` retention of unmapped segments until pool finalize in `vka_mem.c`, RSS grew continuously (e.g., 4.7 to 9.8 GB on *Luigi's Mansion 3*) until `lmkd` pressure and eviction sweeps stalled GPU/CPU pipelines and collapsed frame rates to 15 FPS.

Epoch Gates `NvnDropPoolFtOnFinalize`, `VkImgDead`, `VkImgGpuOnce`, and `VkTexLingerFresh`, paired with `rt-texture texlimit.rs` working-set protection and `ShadowBufferPool`, eliminate unbounded pool/image accumulation.

#### `ShadowBufferPool` write-protect pacing and `lslab` bounds

On non-UMA drivers lacking `VK_EXT_map_memory_placed` and `ExportedAlias`, full-slab `memcmp` scans caused 116+ ms/frame CPU stalls on stock Mali and Samsung SPAL drivers. `ShadowBufferPool` (`crates/rt-vk-backend/src/memory/shadow.rs`) replaces brute-force scans with page write-protection tracking:

- **Dirty-span invalidation and 256 KiB hot-chunk hysteresis**: retired `dirty_span` ranges are invalidated before fast-path evaluation or re-protection, and repeatedly written 256 KiB chunks bypass repeated trap/re-protect fault storms.
- **Shadow efficiency telemetry (`rt-vk-backend diag/host/perf`)**: each 5-second `pace_tick()` emits `shadow pool` deltas (`slabs`, `syncs`, `fast_skips` with the clean slabs passed over a sync, `pages_copied`, `hot_chunks`) via `vka_shadow_stats()`.
- **Bounded frame-generation slabs (`crates/rt-framegen`)**: when Lossless Scaling is enabled, `SlabPlanner` suballocates optical-flow and motion-vector intermediates inside `MAX_SLABS = 16` pooled `16 MiB` device slabs (`LSFG_SLAB_BYTES`) rather than churning Vulkan allocations on dynamic-resolution transitions.

### 4. Tight CPU busy-wait spinning and ADPF work-duration pacing (`rt-vk-backend diag/host/perf`)

Guest spin loops (`dm_spin_wait`) and tight polling in `hle_thread.c` / `rt-vk-backend diag/host/replay_worker.rs` kept prime/gold CPU cores executing tight ALU loops at peak voltage while making zero rendering progress. Peanuts Native replaces blind spinning with two coordinated host mechanisms:

- **Tiered spin-to-futex wait budget (`HostPowerAwareSpinFutex`, `PackerRewriterSpinWait`)**: `PnHostPolicyConfig::thread_pacing = PnThreadPacingPolicy::PowerSave` and `spin_budget_us = 25` bound brief lock contention to low-power ARM64 `wfe` / `yield` pauses before parking cleanly in `FUTEX_WAIT`, letting CPU cores drop into deep idle C-states.
- **ADPF hint context and work-duration telemetry (`rt-vk-backend diag/host/perf`)**:
  - `vka_perf_thread()` sets `THREAD_PRIORITY_URGENT_DISPLAY` (`nice -8`) and registers up to `MAXT = 16` frame-carrying threads into Android's `APerformanceHintManager` (`API 33+`; `ASessionCreationConfig_setGraphicsPipeline` on `API 36` when `dev.adpf_pipeline` is enabled, falling back cleanly to a plain hint context if refused).
  - Starting at `API 35`, `vka_perf_frame()` reports `CLOCK_THREAD_CPUTIME_ID` CPU duration plus actual GPU work duration (`AWorkDuration_setActualGpuDurationNanos`, `APerformanceHint_reportActualWorkDuration2`) when `live->adpf_gpu` is active. With `DM_VK_ADPF_SPAN`, reports measure recording-start to GPU-end (`vka_floor_span_of`, `vka_frame_start_ns`) against `vka_floor_period_ns()` so the OS governor sees slack rather than treating idle vsync waits as 100% target load.
  - **60-present period debounce (`vka_period_min_ns`)**: `vka_perf_frame()` requires `60` consecutive presents within `2%` of the candidate period before lowering `vka_period_min_ns`, preventing a single 120 Hz menu tick (`8.3 ms`) from forcing a 60 FPS game (`16.7 ms`) onto an `8.3 ms` clock target.
  - **Throttled thermal queries (`dm_thermal_now`)**: caches `AThermal_getCurrentThermalStatus` at most once per second (avoiding per-frame binder overhead) when `vka_rt_thermal_cap()` is enabled, mapping Android thermal states (`0..5`) onto the `[0 .. 3]` (`nominal`, `fair`, `serious`, `critical`) thermal-cap scale.
  - **Off-thread long-frame sampling (`dm-lfthreads`)**: when `dev.longframe_threads_ms > 0` (`250 ms` default), a detached sampler thread maintains a `TS_RING = 16` ring of up to `TS_MAX = 192` thread `/proc/self/task/<tid>/schedstat` snapshots so `[longframe]` diagnostics never block the present thread.
  - **5-second pace and scheduling telemetry (`pace_tick`, `pace_cost`)**: every `pace_log_ms` (`5000 ms`), `rt-vk-backend diag/host/perf` samples `vkpace` p50/p90 GPU busy vs recording-start-to-GPU-end spans and emits `pace cost` attribution:
    - **Recording phases**: `draws`, `texture prepare` (`vka_tex_prepare`), `submission start` (split into GPU command-buffer slot waits, segment joins, and queue-idle waits), `commit` (encoder drain, uploads, `vkQueueSubmit`), and `other records`, which the `pace work` line splits by kind of work (`crates/rt-vk-backend/src/diag/work.rs`).
    - **Lock and queue contention**: submit-lock wait time vs driver submit time, plus present-path and GPU-clock-floor lock hold durations (`vka_qhold_stats`).
    - **Kernel scheduler & clock readouts**: reads `/proc/self/task/<tid>/schedstat` (`run_ns`, `wait_ns`, voluntary blocked vs involuntary preempted switches) for both replay and encoder threads, `/sys/devices/system/cpu/cpufreq/policy*/scaling_cur_freq` (`max_freq`), and `/sys/class/kgsl/kgsl-3d0/gpuclk` (`max_gpuclk` or `devfreq`) so thermal clock throttling vs CPU scheduling bottlenecks are immediately distinguishable.
  - **Long-frame hitch attribution (`mtl_frame_extra`, `mtl_gpu_extra`)**: when any frame exceeds `100 ms`, `rt-vk-backend diag/host/perf` isolates replay worker queue stalls (`vka_worker_waits`), encoder ring waits (`vka_enc_waits`), pipeline cache saves/prewarm waits (`vka_pso_waits`), pool placement and give-back waits (`vka_mem_waits`), new image creation/upload time (`vka_tex_new_stats`), kept-result pipeline waits (`vka_pso_frame_waits`), and GPU span vs busy delta (`vka_gpu_span_ms` vs `mtl_gpu_ms`, separating GPU stalls waiting on CPU recording from actual GPU shader cost), printed 8 frames later alongside the top 3 busiest threads from `dm-lfthreads`.

### 5. KGSL clock-floor pinning (`gpu_floor/beat.rs`) and `floor_auto()` mechanics

The single largest heat contributor in `v0.1.8-1` onward was unconditional GPU clock-floor pinning combined with always-on idle helpers:

- **KGSL `CP_NOP` heartbeat state machine (`crates/rt-scheduler/src/gpu_floor/beat.rs`)**: on Snapdragon 8 Gen 2 / 8 Gen 3 kernels (`gen7 hwsched`), Turnip did not mark its own contexts with `KGSL_CONTEXT_PWR_CONSTRAINT` (`0x800`), so Adreno 740 ran normal kernel DCVS (401 to 550 MHz on `v0.1.5-1`). When enabled, `gpu_floor/beat.rs` opens `/dev/kgsl-3d0` (`O_RDWR | O_CLOEXEC`), creates a dedicated context via `DRAWCTXT_CREATE` (`CONTEXT_NO_GMEM_ALLOC | CONTEXT_PREAMBLE | PWR_CONSTRAINT`), allocates a 4096-byte buffer via `GPUMEM_ALLOC_ID`, maps it and writes four `CP_NOP` (`0x70108000`) packets, sets `SETPROPERTY` (`PROP_PWR_CONSTRAINT`, `CONSTRAINT_PWRLEVEL` = `PWR_MAX`), and submits one `CP_NOP` via `GPU_COMMAND` once per replayed submission (throttled to `PN_GPU_FLOOR_BEAT_MS`, default `8` ms). Each beat triggers `kgsl_pwrctrl_set_constraint`, pinning Adreno 740 at **680 MHz max clock and voltage** for `QCOM_KGSL_IDLE_TIMEOUT` (`80` ms). When paused or backgrounded, beats stop and the floor lapses within 80 ms; after 4 refused submissions (`MAX_REFUSED`) the beat closes its descriptor and stays off for the run.
- **Binary `floor_auto()` backoff and ADPF fallback (`vka_dev.c`)**: Turnip's `floor_auto()` is binary (0% or 100%), initializes at 100%, lowers only when `p90 < period - 5.0 ms` (< `11.67 ms` at 60 FPS), and locks back to 100% for up to **4,800 frames (80 seconds)** after any single `> 17.17 ms` frame spike, roughly doubling GPU wattage (+10 to 15 C alone). `floor_mode()` also supports `2` (`vka_floor_tail_add` / `vka_floor_commit` / `vka_floor_done`) for submission-scoped floors. When neither `VK_QCOM_queue_perf_hint` nor KGSL constraint applies (`vka_floor_adpf()`), GPU clock scaling delegates cleanly to ADPF frame-span reporting.
- **Idle subsystem waste**: on dual-screen AYN Thor hardware, `StatsView` (`v0.1.8-1`) rendered a live 30 FPS scrolling graph on the second AMOLED panel whenever `gpuBusy < 85%` (true continuously while the clock floor pinned GPU to 680 MHz), alongside 250 ms UI ticks and 1 to 2 s sysfs reads. Separately, `LocalStart.java` injected `DM_COOP=auto` on plain single-player launches of `nn::ldn` games, making `dm_coop_node_made()` non-NULL and causing `vka_present.c:local_play()` to silently disable panel-refresh pacing.

## Implemented thermal and zero-idle defaults

`PnEngineConfig` enforces cool defaults verified by unit tests in `crates/rt-config`:

| Subsystem / Invariant | Default field / gate | Idle threads & allocations | Per-frame runtime overhead when inactive |
|---|---|---|---|
| GPU clock floor (`gpu_floor/beat.rs`) | `gpu_floor = Off`, `PN_GPU_FLOOR_BEAT = 0` | `0` KGSL contexts, `0` `/dev/kgsl-3d0` fds | `0` `CP_NOP` ioctls; kernel DCVS scales clocks normally |
| Render locality & compression | `VkChunkBaseline600`, `VkUbwcEnabled` (`600` draws, `ubwc_enabled = true`) | Shared replay ring | Preserves GMEM/AFBC residency across 600-draw chunks |
| Host pacing & NVN pool hygiene | `HostPowerAwareSpinFutex` (`25 us`), `NvnDropPoolFtOnFinalize` | `0` busy-spin loops | Bounded `wfe` -> `FUTEX_WAIT`; `g_ft` freed on finalize |
| Companion runtime (`rt-companion`) | `companion_active = false`, `pn_companion_is_active() == 0` | `0` threads, `0` buffers | `pn_companion_tick_zero_idle()` returns `0` immediately |
| Co-op / Online / Cheats / Mods / Overlay | All 8 `PnActiveFeatures` booleans `false` (`HostCoopZeroIdle`) | `0` sockets, `0` polling threads | Single predicted-not-taken flag check; panel pacing preserved |
| Diagnostics (`PnDebugConfig`) | `any_active = false`, `flags = 0` | `0` dump buffers | Single bitwise guard across draw/tex hot paths |
| Optional framegen (`rt-framegen`) | `framegen_active = false`; when on: `MAX_SLABS = 16` x `16 MiB` `lslab` | `0` slabs when off | `VkPipelineCache` reuse + `SHADER_READ_ONLY_OPTIMAL` (AFBC safe) |

## Live 5-second thermal and memory-pressure adaptive loop

To curb sustained throttling and allocator churn during long play, `rt-vk-backend diag/host/perf` drives a closed-loop thermal and memory-pressure controller across `vka_hal.c`, `crates/rt-gpu-hal/src/adaptive.rs`, and `vka_framegen.c`:

```text
  rt-vk-backend diag/host/perf : pace_tick() every frame; pn_hal_live_due() every 5 s
       |  AThermal_getCurrentThermalStatus() + /proc/meminfo
       v
  vka_hal.c : vka_hal_live_adapt_tick() -> pn_hal_live_step() (+ PSI / major faults)
       |  FFI call into crates/rt-gpu-hal/src/adaptive.rs
       v
  pn_hal_adapt_step(&state, &sample, &advice)
       |  Immediate escalation; HYST_TICKS = 3 (15 s) step-down hysteresis
       v
  PnAdaptiveAdvice -> vka_framegen.c (vka_fg_frame) & HAL cache/staging caps
       - lsfg_flow_pct: 65 -> 55 -> 42 -> pause_lsfg = true (Critical)
       - staging_burst_pct: 100 -> 75 -> 50 -> 25
       - gpu_floor_cap_pct: 100 -> 75 -> 40 -> 0
       - cache_trim_level: 0 -> 1 -> 2
```

### Thermal and memory thresholds (`adaptive.rs`) and FFI contract

`vka_hal.c:vka_hal_live_adapt_tick()` samples `/proc/meminfo` (`MemTotal`, `MemAvailable`) and passes it with `android_thermal_status` and the observed frame period (`frame_ms_tenths`, `target_frame_ms_tenths`) to `pn_hal_live_step` (`crates/rt-gpu-hal/src/live.rs`), which adds the kernel's memory pressure (`/proc/pressure/memory`, else major faults per second), steps the controller under its own lock, keeps the advice for `pn_hal_live_cache_trim`, `pn_hal_live_staging_burst_pct` and `pn_hal_floor_top`, and writes the `hal-adapt` line; the C side then publishes lock-free atomics (`g_live_lsfg_flow`, `g_live_lsfg_paused`, `g_live_thermal_lvl`, `g_live_mem_press`):

```c
typedef struct PnAdaptiveSample {
    int32_t temp_c_tenths;          /* SoC/GPU temp in 0.1 C (<= 0 = unavailable) */
    uint8_t android_thermal_status; /* PowerManager 0=none .. 5=emergency */
    uint32_t avail_ram_mb;          /* /proc/meminfo MemAvailable in MiB */
    uint32_t total_ram_mb;          /* /proc/meminfo MemTotal in MiB */
    uint32_t frame_ms_tenths;       /* Observed frame time in 0.1 ms */
    uint32_t target_frame_ms_tenths;/* Target frame period in 0.1 ms */
} PnAdaptiveSample;

typedef struct PnAdaptiveAdvice {
    PnThermalLevel thermal_level;   /* Cool=0, Warm=1, Hot=2, Critical=3 */
    PnMemPressure mem_pressure;     /* Normal=0, Tight=1, Critical=2 */
    uint32_t lsfg_flow_pct;         /* Optical flow scale % (0 when paused) */
    uint32_t staging_burst_pct;     /* Staging burst budget % (100/75/50/25) */
    uint8_t cache_trim_level;       /* 0=none, 1=tight, 2=critical */
    uint32_t gpu_floor_cap_pct;     /* Max allowed GPU floor % (100/75/40/0) */
    bool pause_lsfg;                /* True at thermal or memory Critical */
} PnAdaptiveAdvice;
```

The live tick passes `temp_c_tenths = 0`: Android's status and headroom alone decide the thermal level there, and the temperature is only logged (`temp_c` in the `hal-adapt` line). It is the hottest of all CPU and GPU sensors, so a peak of one of them was enough: on an AYN Thor (Adreno 740) in *Mario Kart 8 Deluxe* it read 94.3 C at Android's status 0, and that level held for 78 s with frame generation paused.

`pn_hal_adapt_step` evaluates `temp_c_tenths` alongside Android `PowerManager` thermal status and `/proc/meminfo` RAM ratios using pure integer math:

| State axis | Tier | Enter condition | Step-down condition (`HYST_TICKS = 3`, 15 s) |
|---|---|---|---|
| `PnThermalLevel` | `Cool` (`0`) | `< 65.0 C` and `status == 0` | Baseline state |
| `PnThermalLevel` | `Warm` (`1`) | `>= 65.0 C` or `status in {1, 2}` | `<= 61.0 C` (`TEMP_HYST_TENTHS = 40`) and `status == 0` for 3 ticks |
| `PnThermalLevel` | `Hot` (`2`) | `>= 75.0 C` or `status == 3` | `<= 71.0 C` and `status < 3` for 3 ticks |
| `PnThermalLevel` | `Critical` (`3`) | `>= 85.0 C` or `status >= 4` | `<= 81.0 C` and `status < 4` for 3 ticks |
| `PnMemPressure` | `Normal` (`0`) | Above `tight_enter` | Baseline state |
| `PnMemPressure` | `Tight` (`1`) | `avail <= max(8% total, 768 MiB)` | `avail >= tight_enter + max(4% total, 250 MiB)` for 3 ticks |
| `PnMemPressure` | `Critical` (`2`) | `avail <= max(4% total, 384 MiB)` | `avail >= crit_enter + max(4% total, 250 MiB)` for 3 ticks |

Escalation is immediate whenever a 5-second sample crosses into a higher severity level; recovery requires `3` consecutive relief ticks (`15` seconds at the controller's own 5 s tick) so transient thermal or memory spikes never flap frame generation or staging budgets.

### LSFG optical-flow stepping (`vka_framegen.c`)

`PnAdaptiveAdvice` emits four coordinated throttling levers (`lsfg_flow_pct`, `staging_burst_pct`, `cache_trim_level`, `gpu_floor_cap_pct`) plus `pause_lsfg`:

| `PnThermalLevel` / `PnMemPressure` | `lsfg_flow_pct` (from `base = 65%`) | `staging_burst_pct` | `gpu_floor_cap_pct` | `cache_trim_level` | `pause_lsfg` |
|---|---|---|---|---|---|
| `Cool` + `Normal` | `65%` (`100%` of base) | `100%` | `100%` | `0` | `false` |
| `Warm` (`Normal` / `Tight`) | `55%` (`65 * 85 / 100`) | `75%` | `75%` | `0` / `1` | `false` |
| `Hot` (`Normal` / `Tight`) | `42%` (`65 * 65 / 100`) | `50%` | `40%` | `0` / `1` | `false` |
| `Critical` (thermal or memory) | `0%` (paused) | `25%` | `0%` | `2` (on mem `Critical`) | `true` |

`vka_fg_frame()` polls `vka_hal_live_lsfg_flow_pct()` and `vka_hal_live_lsfg_paused()`, pausing frame synthesis cleanly while preserving the swapchain and `lslab` pool so generation resumes without stutter once temperatures or available RAM recover.

## Adaptive-HAL image cache RAM ceilings (`rt-texture texlimit.rs` / `vka_tex.c`)

`vka_tex.c` pairs Linux Pressure Stall Information (`/proc/pressure/memory` `some avg10`) with Adaptive-HAL device-tier ceilings (`vka_hal_tex_cache_cap_bytes` -> `pn_hal_tex_cache_cap_mb`) inside `crates/rt-texture/src/texlimit.rs`:

| `PnDeviceTier` | Normal cache cap (`hal_cap_bytes`) | Pressure cap (`pressed` or `MemAvailable` clamp) | Protected floor & working set |
|---|---|---|---|
| `LowMem` | `512 MiB` | `512 MiB` (`< 1024 MiB` or `pressed`) | `max(ws_bytes, texlimit::PN_TEX_TL_FLOOR)` (`512 MiB`) |
| `MidRange` | `768 MiB` (or `tex_cache_budget_mb` if higher) | `512 MiB` (`< 1024 MiB` or `pressed`, `512..640 MiB` budget band) | `max(ws_bytes, texlimit::PN_TEX_TL_FLOOR)` (`512 MiB`) |
| `HighEnd` | Uncapped (`0`, governed by `MemAvailable` + heap budget) | `1024 MiB` (`< 1024 MiB` or `pressed`) / `1536 MiB` (`1024..1535 MiB`), or `tex_cache_budget_mb` if higher | `max(ws_bytes, texlimit::PN_TEX_TL_FLOOR)` (`512 MiB`) |

Key eviction invariants enforced in `rt-texture texlimit.rs`:

```text
  texlimit::reserve(mem_total, cfg, pressed):
    small = max(mem_total / 32, 512 MiB)
    if cfg.psi && pressed && mem_total <= 12 GiB: max(mem_total / 8, small)
    else if !cfg.psi && mem_total <= 12 GiB: mem_total / 8
    else: small

  texlimit::limit(in, cfg, pressed):
    lim = min(img_bytes + max(mem_avail - reserve, 0),
              heap_budget ? (heap_budget - heap_budget/16 - other) : heap_size/2)
    lim = max(lim, 512 MiB)
    if psi >= 25.0% && pressed: lim = max(min(lim, img_bytes - (img_bytes - ws_bytes)/8), 512 MiB)
    if hal_cap_bytes > 0:       lim = min(lim, max(hal_cap_bytes, ws_bytes, 512 MiB))

  texlimit::target(lim, ws_bytes, cfg, pressed):
    t = (cfg.psi == 1 && pressed) ? lim : (lim - lim / 16)
    return max(t, ws_bytes)
```

- **8-frame working-set protection (`texlimit::PN_TEX_TL_WS_FRAMES = 8`)**: `texlimit::keep_ws()` marks every image touched within the last 8 frames as `ws_bytes`. Both `hal_cap_bytes` and `texlimit::pressure_limit()` clamp above `texlimit::keep_bytes(ws_bytes) = max(ws_bytes, texlimit::PN_TEX_TL_FLOOR)` (`512 MiB`), `texlimit::skip_ws()` skips working-set images during pruning, `texlimit::guard_ws()` prevents whole-image eviction drops below the protected floor, and `texlimit::PN_TEX_TL_KEEP_FRAMES = 2` keeps active frames resident.
- **PSI hysteresis (`texlimit::psi_update`)**: enters pressure at `texlimit::PN_TEX_TL_PSI_HOLD = 10.0%` (`some avg10`), exits only below `texlimit::PN_TEX_TL_PSI_EASE = 3.0%` once `MemAvailable >= reserve + 256 MiB`, and above `texlimit::PN_TEX_TL_PSI_SHRINK = 25.0%` reclaims `1 / texlimit::PSI_STEP` (`1/8`) of `(img_bytes - ws_bytes)` per update (`texlimit::target()` drops the 1/16 prune margin while pressed to stop thrash).
- **Single-bake vs redrawn GPU-target distinction (`texlimit::PN_TEX_TL_GPU_FRAMES = 120`)**: `texlimit::gpu_wrote()` and `texlimit::gpu_redrawn()` require at least `texlimit::REDRAW_RUN = 3` writes spaced at most `texlimit::REDRAW_FRAMES = 4` frames apart before `texlimit::gpu_allow()` (`VkImgGpuOnce`) permits pressure eviction after 120 unused frames, protecting once-baked terrain/lookup textures while `texlimit::dead_kind()` reclaims orphaned (`1`) or storage-superseded (`2`) targets (`VkImgDead`).
- **Time-budgeted deterministic eviction order (`texlimit::order`, `texlimit::budget_spent`)**: `texlimit::evictable()` excludes held, video-playing, and fence-pending images; `texlimit::order()` evicts CPU-reuploadable images (`gpu_owned == 0`) strictly before GPU-only images in LRU order; `texlimit::budget_spent()` honors `DM_VK_PRUNE_MS` by checking elapsed time every 8 evictions so frame-time spikes stay bounded.
- **PSI text parsing safety (`texlimit::psi_field`)**: parses `/proc/pressure/memory` (`some avg10=` and `full avg10=`) directly without `stdio`, rejecting partial key prefixes, missing numbers, or out-of-range values outside `[0.0, 100.0]` (`-1` holds the prior hysteresis state).

### Device tier & `texlimit::limit` decision flow

```text
  vka_tex.c : pn_vkb_tex_prune()
       |
       +-- if DM_VK_IMG_LIMIT_MB > 0  --> pinned limit, PSI pressure disabled
       |
       +-- else:
             1. read /proc/meminfo + /proc/pressure/memory + VK_EXT_memory_budget
             2. pressed = texlimit::psi_update(psi_some10, hold=10%, ease=3%, reserve+256MiB)
             3. hal_cap_bytes = vka_hal_tex_cache_cap_bytes(mem_avail, pressed)
             4. lim = texlimit::limit(&in, &cfg, pressed)  // clamped >= max(ws_bytes, 512MiB)
             5. if total_bytes > lim: prune in texlimit::order() down to texlimit::target()
```

## Measured verification baselines and regression gates

### Device measurements and field baselines

| Target / Scenario | Configuration | Measured telemetry | Date / Commit |
|---|---|---|---|
| AYN Thor (Adreno 740, Android 13) | *Super Mario Odyssey* `PN_GPU_FLOOR_BEAT=1` vs `0` bisect | Battery power **`3.65 W` -> `2.58 to 2.71 W`** at steady **`59.8 FPS`** | Track A WP-03 bisect |
| AYN Thor (`peanuts-conformance/2`) | `QualcommStock` (`ExportedAlias`, `bcn_mask=0x7f`) | **9/9 PASS** (`0` fallback), `3.642 s`, `334.34 FPS`, `1.975 / 2.991 ms` CPU/GPU, **`0.574 W`**, `+1.461 MiB` RSS | 2026-12-14 (`b1a76da6d0a9`) |
| AYN Thor (`peanuts-conformance/2`) | `Simulated Mali` (`ShadowBufferPool` + Rust BCn + DummyDesc, `bcn_mask=0x00`) | **9/9 PASS** (`7` fallback), `3.391 s`, `333.33 FPS`, `2.019 / 3.000 ms` CPU/GPU, **`+0.086 MiB`** RSS (`fg.chain_smoke`: `22/22` pcache hits, `0.00 MiB` RSS delta) | 2026-12-14 (`b1a76da6d0a9`) |
| AYN Thor (`peanuts-conformance/2`) | `Turnip T30` (baseline round) | **8/8 PASS** | 2026-12-13 |
| Samsung Exynos 2400 (Xclipse 940) | `vka_dev.c` / `XclipseRadv` capability alignment | Per-format `BC1`..`BC3` probing (`bcn_mask=0x07`) under SPAL; skips blocking 2 s host-event timeline probe on Mesa RADV | 2026-12-14 (`b1a76da6d0a9`) |
| Poco F6 / Retroid Pocket G2 (Adreno 735) | Field logs (*Tears of the Kingdom* 0.1.11 / *Batman: Arkham City*) | KGSL floor pinned at `100%` in 597/641 windows (93% of frames, 40 to 45 C vs 37 C) on Poco F6; steady 60 FPS *Batman: Arkham City* runs on Retroid Pocket G2 | Community field baselines |

Live gameplay runs on real ARM Mali (`MaliStock`, `MaliPanVk`), PowerVR (`GenericFallback`), and Samsung Xclipse devices should exhibit similar reductions in RSS drift, write-protect CPU stalls, and sustained SoC power via `ShadowBufferPool`, Adaptive-HAL `rt-texture texlimit.rs` ceilings, and 5-second LSFG flow stepping, pending community `peanuts-conformance/2` and gameplay thermal logs.

### Canary regression gate thresholds and ABBA methodology

Skin temperature alone lags thermal mass and varies with ambient airflow. Controlled ABBA comparisons therefore pair steady-state `temp_c_steady` with fan-independent electrical wattage (`power_w_avg` from `BatteryManager` current x voltage) and structural GPU/memory counters (`render_passes_per_frame`, `vk_barriers_per_frame`, `vk_submits_per_frame`, `tex_uploads_per_frame`, and `ram_drift_mb_per_min` between 0 and 10 minutes). Synthetic hardware probes (`perf.soak` at 1,000 draws/frame and `hal.adaptive`) isolate driver and allocator behavior without commercial game variance ([conformance.md](conformance.md)).

Hot-path runtime changes are evaluated against controlled ABBA runs using the canary title set (*Super Mario Odyssey*, *Mario Kart 8 Deluxe*, *Hollow Knight*, *Luigi's Mansion 3*, *Octopath Traveler 0*, plus a Mali/stock reference target) under explicit regression ceilings:

| Metric | Failure threshold vs baseline | Protects against |
|---|---|---|
| `fps_avg` / `fps_p1` | Worse by `> 2%` / `> 5%` | Throughput or frame-pacing regressions |
| `cpu_frame_ms` / `gpu_frame_ms` | Worse by `> 5%` | Hot-path CPU bloat or shader/GPU cost masked by a 60 FPS cap |
| `power_w_avg` | Worse by `> 7%` | Fan-independent wattage and clock-pinning regressions |
| `temp_c_steady` (5-min soak) | Worse by `> +2.5 C` | Sustained thermal creep across multi-minute play |
| `render_passes_per_frame` / `barriers_per_frame` | Increase `> +10%` (without Epoch Gate) | Adreno GMEM and Mali tile-cache flush regressions |
| `ram_drift_mb_per_min` (5-min static soak) | `> +15 MB/min` monotonic growth | Texture, pool, or staging leaks before `lmkd` kills |

## Related chapters

- [README.md](README.md): Master core architecture overview and engineering invariants
- [runtime-config.md](runtime-config.md): `PnEngineConfig`, atomic `PnLiveControls`, and Universal Epoch Gates
- [gpu-hal.md](gpu-hal.md): `crates/rt-gpu-hal`, `ShadowBufferPool`, per-format `bcn_native_mask`, and Mali/Xclipse support
- [frame-generation.md](frame-generation.md): `crates/rt-framegen` `lslab` pooling, AFBC layouts, and LSFG adaptive scaling
- [conformance.md](conformance.md): `peanuts-conformance/2` telemetry and `perf.soak` / `hal.adaptive` probes
- [companion-and-extensions.md](companion-and-extensions.md): `pn_companion_is_active()` and zero-idle companion gating

Thermal forensics, epoch power discipline, Adaptive-HAL scaling, and zero-idle cost enforcement were designed and built by [davdxpx](https://github.com/davdxpx) (**Co-Lead & Chief Architect**), building on upstream runtime, Vulkan replay, and thermal/ADPF foundations by [igawa6](https://github.com/igawa6).
