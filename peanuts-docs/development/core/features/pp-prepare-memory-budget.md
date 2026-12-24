# Startup Shader Preparation Memory Budget

Author: `davdxpx` (`crates/rt-vk-backend/src/pipeline/prepare.rs`, `programs.rs`, `parts_cache.rs`; the budget is `prep_budget_step()` in `crates/rt-pso/src/prep_guard.rs`).

Status: Wired into `prepare()`, `Step::work()`, `Programs::make()`, `Programs::new()`, `Programs::begin_game()`, `Programs::reclaim()`, and `nxhost_prewarm_skip()`. Until 2026-12-24 this was C in `vka_pso.c` (`pp_prepare`, `pp_main`, `pcl_*`). On-device peak `RssAnon`, shard flush latency, and low-memory survival measurements have not yet been collected.

## Problem and Motivation

Before guest code starts, `prepare()` compiles shader pipeline library parts for the profile's pair list and the learned program list into a Vulkan pipeline cache. On large titles this phase could exceed 3.5 GiB of resident anonymous memory for four compounding reasons:

1. **Retained shader modules:** `vka_shader_drop_modules()` only ran once at the end of `prepare()` and skipped any shader holding derived module lists (`vin`, `fout`, `img`, `tex`, `gslink`, `gs_claim`, `frz`). Tens of thousands of base and derived `VkShaderModule` objects accumulated in memory during compilation.
2. **Monolithic parts cache and copy spikes:** Compiling all programs into one cache allowed the blob to grow toward the 1024 MiB cap. Saving via `vkGetPipelineCacheData` allocated `q + q / 4` alongside the driver's internal cache copy, causing a temporary memory spike well above the cache file size.
3. **Retained allocator arenas and mapped shader library pages:** Freed SPIR-V buffers, intermediate IR, and driver compiler arenas stayed resident in allocator freelists and worker TLS arenas across thousands of programs, while clean read-only pages of the mapped `dmsh_vk.lib` file remained in process RSS.
4. **Static worker count and low post-skip floor:** Worker threads ran at a fixed count regardless of rising `RssAnon`, and skipping shader preparation did not raise the remaining `MemAvailable` guard floor for subsequent startup work.

## Architecture and Integration

```mermaid
flowchart TD
    A["prepare() startup"] --> B["Sample baseline RssAnon + MemAvailable + MemTotal"]
    B --> C["prep_budget_step() initial decision"]
    C -->|"PN_PREP_ACT_STOP"| D["Skip step and keep prior shards"]
    C -->|"Active"| E["Pause and quiesce prewarm workers"]
    E --> F["Open an empty, bounded shard"]
    F --> G["Worker Step::work(): pin shaders around the compile"]
    G --> H["Unpin: drop mods + derived lists when pins == 0 and drop allowed"]
    H --> I["Supervisor every 16 programs or >= 1 s: prep_budget_step()"]
    I --> J["FLUSH_SHARD: atomic .sNNNN.bin + .done, destroy old cache, purge"]
    I --> K["PURGE_HEAP: mallopt(M_PURGE, 0) + madvise(MADV_DONTNEED)"]
    I --> L["RECYCLE_WORKER: worker exits after program, supervisor joins and respawns"]
    I --> M["THROTTLE_WAIT / target_threads: excess slots sleep 200 ms"]
    I -->|"Done / STOP / Skip"| N["Final shard flush + drop modules + purge + exit metrics log"]
```

### 1. Shader Library Page Release (`vka_shlib.h`, `vka_shlib.c`)

`vka_shlib_advise_drop(const vka_shlib *L)` issues `madvise((void *)L->base, L->size, MADV_DONTNEED)` on Linux and Android only when `L`, `L->mapped`, `L->base`, and `L->size` are valid and `L->base` is 4096-byte aligned. Because the shader library is mapped read-only from disk, dropping clean pages removes them from RSS immediately without affecting the backing file or causing data loss. `pn_played_advise_drop()` invokes this for the primary library and any loaded mod shader libraries.

### 2. Per-Shader Prepare Pinning and Derived List Cleanup (`pipeline/modules.rs`, `pipeline/shaders.rs`)

No fields are added to `vka.h`. An internal mutex-guarded linear-probe hash table (`g_pin_mu`) tracks active prepare pins per `vka_shader *`.

- `pn_vkb_modules_hold(vka_shader *s)` increments the shader's active pin count.
- `pn_vkb_modules_release(vka_shader *s)` decrements the pin count. When it reaches `0` and dropping is permitted (`pn_vkb_modules_allow_drop(1)`), it locks `g_mu`, detaches `s->mods[]` and all derived lists (`vin`, `fout`, `img`, `tex`, `gslink`, `gs_claim`, `frz`), unlocks both mutexes, and destroys unique non-null handles outside the locks.
- `sh_destroy_mod()` routes destruction through `dsm_pfb()` when the pool-feedback hook is installed so paired late-depth twin modules and relay entries are released instead of leaking.
- Handle deduplication (`sh_mod_push()`) ensures fallback entries in `vin` and `fout` that alias `s->mods[DMSH_VK_MOD_BASE]` are never double-destroyed; if the dedup array cannot grow under OOM, the non-aliased derived handle is destroyed immediately rather than leaked.
- All linear-probe loops in the pin table are bounded by `g_pin_cap`. If allocation fails during `sh_pin_grow()` or a slot cannot be placed, `g_pp_pin_oom` latches on and disables `pn_vkb_modules_allow_drop()` and `shaders::drop_modules()` so an unpinned in-use shader is never destroyed.
- `shaders::drop_modules()` skips currently pinned shaders instead of skipping every shader with derived lists, detaches under locks, and destroys outside `g_mu`.
- `s->mods[variant]` and `s->gs_claim` fast-path reads use acquire atomic loads paired with release stores on write and clear, copying winning handles into locals before unlocking `g_mu`.
- `Programs::make()` pins and unpins shaders strictly on the `prepare()` (`LM_DISCARD`) path across both success and failure returns; background prefetch (`Programs::turn()`) does not pin or drop.

Dropping during `prepare()` is enabled only when detached prewarm workers are quiesced, no kept pipeline library maps (`L_PRE`, `L_FS`, `L_PREFS`) reference shader modules. A worker that hangs in the driver holds its program's shaders for good, so theirs stay.

### 3. Budget Controller (`prepare.rs` `Budget::look`)

The step asks `prep_budget_step()` before spawning workers and every 16 completed programs or >= 1 s in the supervisor loop. Inputs come from:

- `MemAvailable` and `MemTotal` from `/proc/meminfo`
- `held_mb()` from `/proc/self/status` (`RssAnon:`, converted from KiB to MiB)
- `baseline_rss_mb` sampled before worker creation
- the size of the shard being filled (`PartsCache::filled()`)
- the memory floor (`Step::floor()`), whether the driver is PanVK, whether the player pressed Play anyway, and per-interval progress counters

Actions returned by `prep_budget_step()` map directly to runtime operations:

| Action / Field | Runtime Behavior |
| --- | --- |
| `target_threads` | As many threads may work (`Step::may_work()`), counted from the first place without those given up; the others sleep `200 ms` at a time until the last program is taken, then they end, as the step joins them. Until 2026-12-24 they slept on, and a thread given up kept its turn: a step that ended with a lowered target, or whose only working thread hung in the driver, stayed on "Preparing shaders" until Play anyway. On three threads the target falls below that with under 6 GB free or 1.2 GB grown, on two with under 4 GB or 1.8 GB, on PanVK sooner |
| `PN_PREP_ACT_THROTTLE_WAIT` | All workers pause between programs in `200 ms` sleeps, until the last program is taken (then they end, as above); stops cleanly after `15 s` or `15` rounds without recovery |
| `PN_PREP_ACT_RECYCLE_WORKER` | Requests alive workers to exit cleanly after their current program; supervisor joins and respawns fresh pthreads for active slots to release driver TLS and compiler arenas |
| `PN_PREP_ACT_PURGE_HEAP` | Calls `purge()` (`mallopt(M_PURGE, 0)`) and `pn_played_advise_drop()` |
| `PN_PREP_ACT_DROP_MODS` | Calls `shaders::drop_modules()` when dropping is safe |
| `PN_PREP_ACT_FLUSH_SHARD` | Atomically swaps, serializes, writes, and destroys the shard being filled, updates `.sidx` and then `.done`, and purges heap and library pages |
| `PN_PREP_ACT_STOP` | Sets `Step::low_memory` so workers exit cleanly after in-flight programs and progress is persisted |

### 4. One Shard at a Time (`parts_cache.rs`)

During the step, newly compiled shader parts go into an empty shard bounded by `prep_budget_step()` (`64 MiB` or `512` programs). A cache is kept by whoever uses it (`Arc`), so no lock is held while the driver compiles.

On flush (`Step::flush()`):

1. A fresh empty `VkPipelineCache` is created for the next shard (when continuing).
2. A program is given to a thread under a lock of its own (`Step::claims`). When the shards change places, the lowest program that is not done (`Step::low()`) is read under it: every program below it is in this shard or an earlier one. The threads that still compile into the old shard are waited for, but not one that hangs past `DM_VK_PSO_PREP_STUCK_S`; the others go on into the new one meanwhile.
3. A shard in which a compile hangs is read on a thread of its own, for 10 s at most, as a driver may keep a cache to itself while it compiles. If that is not enough the step ends at the last shard. The size of the shard being filled is asked in the same way. (Until 2026-12-24 nothing more was written after a hang, and the next start did it all again.)
4. The old shard is serialized with `vkGetPipelineCacheData()` (so temporary allocation is bounded to the shard size instead of a monolithic cache), written whole or not at all to `<parts>.s<NNNN>.bin` and reflected in `<parts>.done`, which is advanced only when the shard was written (or when no part was compiled into the last one, which then gets no file). If there are `256` shards or a write fails, it does not advance past unpersisted data.
5. Soft-RSS `PN_PREP_ACT_FLUSH_SHARD` requests are gated by `done_in_shard >= 64 || shard_bytes >= 16 MiB` (unless under `THROTTLE_WAIT`/`STOP` or final flush) to avoid burning shard slots prematurely.
6. The old shard is destroyed, followed by `purge()` and `pn_played_advise_drop()`.

At `Programs::new()`:

- Legacy monolithic `<parts>` headers are validated with a 32-byte header read (`cache_file_bytes()`) before reading the full file.
- Discovered `<parts>.s<NNNN>.bin` shards are validated by header and sorted ascending; the next one written is `max_idx + 1`.
- Where shards stay closed and `<parts>.sidx` does not say that all of them were looked through, the lists are walked again from the start (`Walk`): the closed shards are opened three at a time, in order, beside the programs that filled them, and what is found goes into the index instead of being compiled again. `core-0.1.6` wrote shards without an index. The same walk finds the parts of unchanged shaders after an update of the library.
- If the stamp mismatches and `legacy + shard_bytes > keep_max`, the stamp, then both legacy and shard files are removed for a clean rebuild.
- A main file that could not be written is not tried again in that run, and its stamp stays: the older file is still whole.
- With 12 GB of memory, not on PanVK, and up to `256 MiB` in all, the shards are merged into the main cache in memory; their files are unlinked once that one is written.
- Otherwise (low RAM, PanVK, or total above `256 MiB`), shards stay on disk behind a bounded LRU of open `VkPipelineCache` handles (`2` on low RAM or PanVK, `4`, `6` and `8` from 8, 12 and 16 GB on).
- In gameplay `PartsCache::make()`, frame-path fetches (`VK_PIPELINE_CREATE_FAIL_ON_PIPELINE_COMPILE_REQUIRED_BIT`) look only in the main cache and the open shards, with no disk I/O. Other callers look in the run's own cache (the delta) and then in closed shards, through the bounded LRU, before they compile into the delta. LRU evictions do not call `purge()`.
- Without a main cache (shards alone), `Programs::begin_game()` opens an existing `<parts>.delta` as the run's own, so earlier gameplay parts are preserved.
- `Programs::reclaim()` closes idle open shards alongside the main cache and calls `purge()`.

### 5. Post-Skip Memory Floor (`nxhost_prewarm_skip`)

`Step::floor()` is `DM_VK_PSO_PREP_MIN_AVAIL_MB`, and once Play anyway was pressed (`nxhost_prewarm_skip()`) at least `DM_VK_PSO_SKIP_MIN_AVAIL_MB` (default `2560` MiB, read once at the start). Both the check before each program and `prep_budget_step()` keep to it.

### 6. Exit Summary Log

At `prepare()` exit, the completion log reports peak `RssAnon`, baseline `RssAnon`, peak active shard size in MiB, purge count, recycle count, flushed shard count, and final `MemAvailable`.

## Expected Behavior Across Backends

All points below are unverified on real hardware and stated as expected behavior:

- **Qualcomm Adreno Turnip:** Should cap peak `RssAnon` during large title shader preparation by dropping unused modules and flushing bounded shards instead of holding a single monolithic cache.
- **Qualcomm Adreno Stock:** Should reduce allocator retention and eliminate large `vkGetPipelineCacheData` copy spikes during preparation.
- **Arm Mali Stock:** Should bound compiler memory growth via periodic heap purges and thread recycling.
- **Arm Mali PanVK:** Should apply the stricter thread cap and `256`-program recycle interval from `prep_budget_step()` and keep shards in the `2`-slot LRU instead of merging.
- **Imagination PowerVR:** Should benefit from the same generic pinning, shard bounding, and heap purging logic with no vendor-specific branches.

## Safety and Edge Cases

- If a `prepare()` worker hangs past `DM_VK_PSO_PREP_STUCK_S`, its shaders stay held and the cache it compiles into is kept by it, so in-flight driver calls cannot touch freed handles. A new worker takes its place, up to eight in all.
- If `THROTTLE_WAIT` persists continuously for `15 s` or `15` supervisor budget rounds (for example when a driver retains memory outside malloc), preparation stops cleanly and persists all completed shards rather than stalling indefinitely.
- Shared vertex shaders across separate flushed shards can be recompiled into a later shard if the earlier shard is closed on disk; gameplay lookup still hits whichever shard contains the part first.
- At most `256` shards are tracked.
