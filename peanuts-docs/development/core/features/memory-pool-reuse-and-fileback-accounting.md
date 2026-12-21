# Memory Pool Reuse and File-Backed Accounting

This note documents the pool reference tracking, safe file-backed mapping transitions, aged hole-punch sweeping, and deferred texture-pool materialization in `engine/gfx/vk_android/vka_fileback.h`, `engine/gfx/vk_android/vka_mem.c`, `engine/gfx/nvn/nvn_gpu.h`, and `engine/gfx/nvn/nvn_texture.c`.

## Pool `sl_work` Reference Tracking and Adjacent Joins

When a pool is being placed by `pool_need()`, the placement path may temporarily release `g_pl` inside `pend_wait()`. Previously, `pool_need()` and `vka_mem_join_due()` kept a stack snapshot of `seglist` (`pe.segs`) and wrote it back after the lock was re-acquired, which could overwrite segment updates made by `join_finish()` and skew `seg_t.refs`.

- `sl_work` links active segment lists (`pool_need()` between removing `g_pool[k].segs` and publishing the result, and `gpb_pool_del()` between table removal and `uncover()`). Registration and removal happen under `g_pmu`, and entries are mutated only while `g_pl` is held.
- `join_finish()` drops its `seglist *l` parameter and updates both `g_pool[0..g_npool)` and `g_sl_work` under `g_pmu`, incrementing `nrefs` only when `sl_add()` succeeds so `s.refs` reflects the actual live references.
- `vka_mem_join_due()` no longer snapshots or overwrites `g_pool[i].segs`. It also peeks at the next queued join request without consuming it; when two adjacent private requests share the middle segment and match in `fd_alias` mode and `shadow` backing across all four strategies (`PlacedMap`, `ExportedAlias`, `AhbAlias`, and `ShadowBufferPool`), it combines them into a single join allocation and copy. If the combined join fails, both original requests remain runnable.
- The lock order remains `g_pl -> g_pmu -> g_rw`.

## Safe `vkfb_take`, Rollback Reserve, and `unknown_lo/hi`

Previously, `vkfb_cut(..., 16)` could silently truncate placements spanning more than 16 file-backed pieces, leaving stale table entries over reused guest addresses.

- `vkfb_take(t, lo, hi, back, &out, &untrack_hi)` detaches one intersecting piece at a time.
- Before allocating or moving data into the backing file (`dm_gfx_pool_fileback()`), the caller checks `vkfb_overlaps()` and reserves a slot with `vkfb_tab_room(&g_fb, 1)` (incrementing `g_fb.reserved`).
- When moving a piece back to anonymous memory (`back = 1`), `vkfb_take()` reserves the rollback slot before returning. On allocation failure, it returns `-1` while leaving the piece tracked.
- When detaching for a placement or release (`back = 0`), the table cannot refuse removal. If splitting a piece fails to grow the table, the right tail stays mapped with its bytes, and `[unknown_lo, unknown_hi)` expands to cover it so `vkfb_overlaps()` blocks future file moves over that span.
- `vkfb_move()` reports `*lost_map = -1` when an unrecoverable recovery `mmap` fails after a failed `mremap`, so callers retain the file extent rather than punching the only copy.
- `vkfb_cut()` remains as a thin compatibility wrapper over `vkfb_take()`.

## Piecewise `fb_fresh`

`vkfb_fresh()` clips a destination copy range `[d, d + n)` to one tracked piece, rejects overflowing or overlapping `src`/`dst` ranges, and uses `mincore()` plus `fallocate(FALLOC_FL_ZERO_RANGE | FALLOC_FL_KEEP_SIZE)` (`vkfb_unwrite()`) to mark non-resident runs of at least `VKFB_FRESH_RUN` (4) pages unwritten without faulting old flash data in.

`fb_fresh()` iterates across split file-backed pools using binary search while holding `g_fbmu` across each `vkfb_fresh()` call so a concurrent `fb_gone()` or `fb_placed()` cannot detach or punch `p->off` mid-unwrite (`fb_fresh()` is not called on any render hotpath).

## `vka_fileback_bytes()` Accounting

`vka_fileback_bytes()` returns the total tracked file-backed pool bytes using `pthread_mutex_trylock(&g_fbmu)` with an `_Atomic uint64_t` cached fallback. Callers holding `g_tmu` (or other locks unrelated to `g_fbmu`) can query the total with no lock-order edge against `g_fbmu`.

## Aged Hole-Punch Sweep

Unmapped or replaced file ranges in `fb_placed()` and `fb_gone()` are no longer punched immediately under `g_fbmu`:

- After releasing `g_fbmu`, `fb_punch_or_defer()` records `(off, len, now_ms)` via `pn_mem_bss_record_unmap()`. If the bounded sweep table is full or rejects the range, it falls back directly to `vkfb_punch()`.
- On the background `vk-maps` thread (`maps_tick()`), `fb_sweep_aged_holes()` snapshots `g_fb_fd` under `g_fbmu`, unlocks `g_fbmu`, and drains ready ranges with `pn_mem_bss_drain_aged()`. When the weak `pn_hal_os_trim_level()` hook reports level 15 or higher, it advances the drain timestamp by `PN_MEM_BSS_PUNCH_AGE_MS` so unmapped holes are punched immediately under OS memory pressure.

## Deferred Texture-Pool Materialization

When `gmem_map` has not yet been bound, addressed non-linear, non-buffer textures do not need immediate backing pool placement:

- `nvn_gpu.h` declares `vka_mem_tex_pool_deferred(uint64_t size)` and `vka_mem_tex_pool_defer_note(uint64_t addr, uint64_t size)` with weak no-op defaults in `nvn_texture.c` for non-Android and host-test builds.
- `nvnTextureGetTextureAddress()` checks `vka_mem_tex_pool_deferred(o->pool->size)` for non-linear, non-buffer textures; when deferred, it records `(o->pool->mem + o->off, o->L.size)` instead of calling `gpb_pool_need()`. `nvnTextureInitialize()` continues to place linear and buffer textures directly.
- `vka_mem.c` stores deferred ranges in a bounded mutex-guarded table (`g_defmu`, 512 entries) that coalesces overlapping or adjacent ranges and falls back to immediate `gpb_pool_need()` on overflow or if `gmem_map` is already active.
- When `vka_mem_set_gmem_active(1)` turns `gmem_map` on, `tex_defer_drain()` copies and clears the queued ranges under `g_defmu` and calls `gpb_pool_need()` outside all locks.
