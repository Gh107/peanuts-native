# Startup Shader Preparation Memory Budget

Author: `davdxpx` (implementation in `vka_shlib.h`, `vka_shlib.c`, `vka_shader.c`, and `vka_pso.c`, driven by `pn_prep_budget_step()` in `crates/rt-gpu-hal`).

Status: Wired into `pp_prepare()`, `pp_main()`, `prog_parts()`, `pcl_open()`, `pcl_fold()`, `pcl_maybe_reclaim()`, and `nxhost_prewarm_skip()`. On-device peak `RssAnon`, shard flush latency, and low-memory survival measurements have not yet been collected.

## Problem and Motivation

Before guest code starts, `pp_prepare()` compiles shader pipeline library parts for the profile's pair list and the learned program list into a Vulkan pipeline cache. On large titles this phase could exceed 3.5 GiB of resident anonymous memory for four compounding reasons:

1. **Retained shader modules:** `vka_shader_drop_modules()` only ran once at the end of `pp_prepare()` and skipped any shader holding derived module lists (`vin`, `fout`, `img`, `tex`, `gslink`, `gs_claim`, `frz`). Tens of thousands of base and derived `VkShaderModule` objects accumulated in memory during compilation.
2. **Monolithic parts cache and copy spikes:** Compiling all programs into one `g_pcl` cache allowed the blob to grow toward the 1024 MiB cap. Saving via `vkGetPipelineCacheData` allocated `q + q / 4` alongside the driver's internal cache copy, causing a temporary memory spike well above the cache file size.
3. **Retained allocator arenas and mapped shader library pages:** Freed SPIR-V buffers, intermediate IR, and driver compiler arenas stayed resident in allocator freelists and worker TLS arenas across thousands of programs, while clean read-only pages of the mapped `dmsh_vk.lib` file remained in process RSS.
4. **Static worker count and low post-skip floor:** Worker threads ran at a fixed count regardless of rising `RssAnon`, and skipping shader preparation did not raise the remaining `MemAvailable` guard floor for subsequent startup work.

## Architecture and Integration

```mermaid
flowchart TD
    A["pp_prepare() startup"] --> B["Sample baseline RssAnon + MemAvailable + MemTotal"]
    B --> C["pn_prep_budget_step() initial decision"]
    C -->|"PN_PREP_ACT_STOP"| D["Skip step and keep prior shards"]
    C -->|"Active"| E["Pause and quiesce prewarm workers"]
    E --> F["Open empty bounded g_pcl_active shard"]
    F --> G["Worker pp_main(): pin shaders around pn_vkb_prepare_parts"]
    G --> H["Unpin: drop mods + derived lists when pins == 0 and drop allowed"]
    H --> I["Supervisor every 16 programs or >= 1 s: pn_prep_budget_step()"]
    I --> J["FLUSH_SHARD: atomic .sNNNN.bin + .done, destroy old cache, purge"]
    I --> K["PURGE_HEAP: mallopt(M_PURGE, 0) / malloc_trim(0) + madvise(MADV_DONTNEED)"]
    I --> L["RECYCLE_WORKER: worker exits after program, supervisor joins and respawns"]
    I --> M["THROTTLE_WAIT / target_threads: excess slots sleep 200 ms"]
    I -->|"Done / STOP / Skip"| N["Final shard flush + drop modules + purge + exit metrics log"]
```

### 1. Shader Library Page Release (`vka_shlib.h`, `vka_shlib.c`)

`vka_shlib_advise_drop(const vka_shlib *L)` issues `madvise((void *)L->base, L->size, MADV_DONTNEED)` on Linux and Android only when `L`, `L->mapped`, `L->base`, and `L->size` are valid and `L->base` is 4096-byte aligned. Because the shader library is mapped read-only from disk, dropping clean pages removes them from RSS immediately without affecting the backing file or causing data loss. `vka_shader_lib_advise_drop()` invokes this for the primary library and any loaded mod shader libraries.

### 2. Per-Shader Prepare Pinning and Derived List Cleanup (`vka_shader.c`)

No fields are added to `vka.h`. An internal mutex-guarded linear-probe hash table (`g_pin_mu`) tracks active prepare pins per `vka_shader *`.

- `vka_shader_pp_pin(vka_shader *s)` increments the shader's active pin count.
- `vka_shader_pp_unpin(vka_shader *s)` decrements the pin count. When it reaches `0` and dropping is permitted (`vka_shader_pp_allow_drop(1)`), it locks `g_mu`, detaches `s->mods[]` and all derived lists (`vin`, `fout`, `img`, `tex`, `gslink`, `gs_claim`, `frz`), unlocks both mutexes, and destroys unique non-null handles outside the locks.
- `sh_destroy_mod()` routes destruction through `dsm_pfb()` when the pool-feedback hook is installed so paired late-depth twin modules and relay entries are released instead of leaking.
- Handle deduplication (`sh_mod_push()`) ensures fallback entries in `vin` and `fout` that alias `s->mods[DMSH_VK_MOD_BASE]` are never double-destroyed; if the dedup array cannot grow under OOM, the non-aliased derived handle is destroyed immediately rather than leaked.
- All linear-probe loops in the pin table are bounded by `g_pin_cap`. If allocation fails during `sh_pin_grow()` or a slot cannot be placed, `g_pp_pin_oom` latches on and disables `vka_shader_pp_allow_drop()` and `vka_shader_drop_modules()` so an unpinned in-use shader is never destroyed.
- `vka_shader_drop_modules()` skips currently pinned shaders instead of skipping every shader with derived lists, detaches under locks, and destroys outside `g_mu`.
- `s->mods[variant]` and `s->gs_claim` fast-path reads use acquire atomic loads paired with release stores on write and clear, copying winning handles into locals before unlocking `g_mu`.
- `prog_parts()` pins and unpins shaders strictly on the `pp_prepare()` (`LM_DISCARD`) path across both success and failure returns; background prefetch (`pf_main()`) does not pin or drop.

Dropping during `pp_prepare()` is enabled only when detached prewarm workers are quiesced, no kept pipeline library maps (`L_PRE`, `L_FS`, `L_PREFS`) reference shader modules, and no worker has been marked stuck via `pn_prep_gone()`. If any worker becomes stuck, the supervisor calls `vka_shader_pp_allow_drop(0)` immediately.

### 3. Rust Budget Controller Wiring (`vka_pso.c`)

`vka_pso.c` includes `../../include/pn_gpu_hal.h` and queries `pn_prep_budget_step()` before spawning workers and every 16 completed programs or >= 1 s in the supervisor loop. Inputs come from:

- `vka_hal_mem_avail_mb()` and `pn_mem_total_mb_cached()` from `/proc/meminfo`
- `rss_anon_mb()` from `/proc/self/status` (`RssAnon:`, converted from KiB to MiB)
- `baseline_rss_mb` sampled before worker creation
- `pp_sample_shard_bytes()` queried from `g_pcl_active` via `vkGetPipelineCacheData(..., &sz, NULL)`
- `g_pg_floor`, `is_panvk` (`vka_hal_backend() == VKA_BACKEND_MALI_PANVK`), `g_pp_skipped`, and per-interval progress counters

Actions returned by `pn_prep_budget_step()` map directly to runtime operations:

| Action / Field | Runtime Behavior |
| --- | --- |
| `target_threads` | Active worker slots `0..target_threads-1`. On three threads the target falls below that with under 6 GB free or 1.2 GB grown, on two with under 4 GB or 1.8 GB, on PanVK sooner. Higher slots set `g_pp_cur[me] = UINT32_MAX` and sleep `200 ms`, until the last program is taken: then they end, as the supervisor joins them (until 2026-12-24 they slept on, and a step that ended with a lowered target stayed on "Preparing shaders" until Play anyway) |
| `PN_PREP_ACT_THROTTLE_WAIT` | All workers pause between programs in `200 ms` sleeps, until the last program is taken (then they end, as above); stops cleanly after `15 s` or `15` rounds without recovery |
| `PN_PREP_ACT_RECYCLE_WORKER` | Requests alive workers to exit cleanly after their current program; supervisor joins and respawns fresh pthreads for active slots to release driver TLS and compiler arenas |
| `PN_PREP_ACT_PURGE_HEAP` | Calls `heap_purge()` (`mallopt(M_PURGE, 0)` on Bionic, `malloc_trim(0)` on glibc) and `vka_shader_lib_advise_drop()` |
| `PN_PREP_ACT_DROP_MODS` | Calls `vka_shader_drop_modules()` when dropping is safe |
| `PN_PREP_ACT_FLUSH_SHARD` | Atomically swaps, serializes, writes, and destroys `g_pcl_active`, updates `.done`, and purges heap and library pages |
| `PN_PREP_ACT_STOP` | Sets `g_pg_lowmem = 1` so workers exit cleanly after in-flight programs and progress is persisted |

### 4. Bounded Active Shard Strategy (`g_pcl_active`)

During `pp_prepare()`, newly compiled shader parts go into an empty active shard `g_pcl_active` bounded by `pn_prep_budget_step()` (`64 MiB` or `512` programs).

On flush (`pp_shard_flush()`):

1. If any worker was marked stuck (`pn_prep_gone_any()`), `pp_shard_flush()` bails out before taking `g_pcl_rw` write lock and leaves `.done` untouched.
2. A fresh empty replacement `VkPipelineCache` is created before taking `g_pcl_rw` (when continuing).
3. Claiming `g_pp_next` and updating `g_pp_cur[me]` are serialized under a leaf mutex (`g_pp_claim_mu`). Under `g_pcl_rw` write lock, the supervisor computes the safe `low` watermark under `g_pp_claim_mu`, then swaps `g_pcl_active` to the new empty cache. Because no worker is inside `parts_create()` during the write lock, every program strictly below `low` has completed into the old shard or an earlier shard.
4. Outside the lock, the old shard is serialized with `vkGetPipelineCacheData()` (so temporary allocation is bounded to the shard size instead of a monolithic cache), written atomically via `pc_write_atomic()` to `<parts>.s<NNNN>.bin`, recorded in `g_shards[]`, and reflected in `<parts>.done` (clamped to `fallback_low` on the final exit flush). `.done` is advanced only when the shard write succeeds (or when the final shard is genuinely empty); if `PP_MAX_SHARDS` is reached or a write fails, the watermark does not advance past unpersisted data.
5. Soft-RSS `PN_PREP_ACT_FLUSH_SHARD` requests are gated by `done_in_shard >= 64 || shard_bytes >= 16 MiB` (unless under `THROTTLE_WAIT`/`STOP` or final flush) to avoid burning shard slots prematurely.
6. The old shard handle is destroyed with `vkDestroyPipelineCache()`, followed by `heap_purge()` and `vka_shader_lib_advise_drop()`.

At `pcl_open()`:

- Legacy monolithic `<parts>` headers are validated with a 32-byte header read (`shard_header_ok()`) before reading the full file.
- Discovered `<parts>.s<NNNN>.bin` shards are validated by header and sorted ascending; `g_pcl_shard_next` resumes at `max_idx + 1`.
- If the stamp mismatches and `legacy + shard_bytes > keep_max`, both legacy and shard files are removed for a clean rebuild.
- When `pn_mem_total_mb_cached() >= 12288 && !is_panvk && (legacy + shard_bytes) <= 192 MiB`, shards are merged into the in-memory `g_pcl` handle and each temporary shard handle is destroyed immediately; merged shard files are unlinked once `pcl_save(1)` persists the merged main cache (when `!pn_prep_gone_any()`).
- Otherwise (low RAM, PanVK, or total above `192 MiB`), shards stay on disk behind a bounded LRU of open `VkPipelineCache` handles (`2` on low RAM or PanVK, `4` on `>= 8 GiB` non-PanVK).
- In gameplay `parts_create()`, frame-path fetches (`LM_FETCH`, `FAIL_ON_PIPELINE_COMPILE_REQUIRED`) probe only already-open caches and `g_pcl_dt` with zero disk I/O. Non-fetch callers probe `g_pcl_dt` and then cold shards through the bounded LRU (bailing out before the write lock if `pn_prep_gone_any()`) before compiling into `g_pcl_dt`. Cold-shard LRU evictions do not call `heap_purge()` per eviction.
- When `g_pcl == NULL` (pure shard mode), `pcl_fold()` loads any existing `<parts>.delta` directly into `g_pcl_dt` so previously compiled gameplay parts are preserved.
- `pcl_maybe_reclaim()` closes idle open LRU shards alongside `g_pcl` and calls `heap_purge()`.

### 5. Post-Skip Memory Floor (`nxhost_prewarm_skip`)

In `pg_open()`, `DM_VK_PSO_SKIP_MIN_AVAIL_MB` is read once at startup through `pn_env_get()` (default `2560` MiB; never read on hot paths), and `g_pg_floor` is raised monotonically via compare-exchange so an earlier `nxhost_prewarm_skip()` floor is never overwritten downward. When `nxhost_prewarm_skip()` is invoked, it sets `g_pp_skipped = 1` and raises atomic `g_pg_floor` to at least `g_pg_skip_floor` (minimum `2560` MiB) so both `vkpg_low_mem()` and `pn_prep_budget_step()` enforce the higher floor.

### 6. Exit Summary Log

At `pp_prepare()` exit, the completion log reports peak `RssAnon`, baseline `RssAnon`, peak active shard size in MiB, purge count, recycle count, flushed shard count, and final `MemAvailable`.

## Expected Behavior Across Backends

All points below are unverified on real hardware and stated as expected behavior:

- **Qualcomm Adreno Turnip:** Should cap peak `RssAnon` during large title shader preparation by dropping unused modules and flushing bounded shards instead of holding a single monolithic cache.
- **Qualcomm Adreno Stock:** Should reduce allocator retention and eliminate large `vkGetPipelineCacheData` copy spikes during preparation.
- **Arm Mali Stock:** Should bound compiler memory growth via periodic heap purges and thread recycling.
- **Arm Mali PanVK:** Should apply the stricter thread cap and `256`-program recycle interval from `pn_prep_budget_step()` and keep shards in the `2`-slot LRU instead of merging.
- **Imagination PowerVR:** Should benefit from the same generic pinning, shard bounding, and heap purging logic with no vendor-specific branches.

## Safety and Edge Cases

- If a `pp_prepare()` worker hangs past `DM_VK_PSO_PREP_STUCK_S`, `vka_shader_pp_allow_drop(0)` disables further module destruction before detaching the worker so in-flight driver calls cannot touch freed handles.
- A worker given up (`DM_VK_PSO_PREP_STUCK_S`) ends the step: its compile keeps the shard that is being filled from being written, so nothing more could be kept. The log says `stopped at N of M programs (a compile hangs in the driver)`, and the next start goes on from the last shard, with `DM_VK_PSO_PREP_GUARD` on without that program. Until 2026-12-24 the others went on for nothing, or, with a target of 1, were held back for the one that never came back, until Play anyway.
- A flush takes `g_pcl_rw` to write, which waits for every compile that is running. It looks after a second whether one of them hangs, and gives up when a worker was given up (`pp_alone()`; until 2026-12-24 it waited without end, and neither `DM_VK_PSO_PREP_STUCK_S` nor Play anyway ended the step).
- If `THROTTLE_WAIT` persists continuously for `15 s` or `15` supervisor budget rounds (for example when a driver retains memory outside malloc), preparation stops cleanly and persists all completed shards rather than stalling indefinitely.
- Shared vertex shaders across separate flushed shards can be recompiled into a later shard if the earlier shard is closed on disk; gameplay lookup still hits whichever shard contains the part first.
- Shard discovery caps tracked shards at `PP_MAX_SHARDS` (`256`).
