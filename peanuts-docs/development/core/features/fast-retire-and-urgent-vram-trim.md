# Fast-Retire, Urgent VRAM Trim, File-Back Accounting, and GPU BCn to ASTC 4x4 Hookup

## Summary

This change integrates five coordinated texture and VRAM lifecycle improvements in `engine/gfx/vk_android/`:

1. **Retiring-bytes accounting and safe retirement draining (`vka_dev.c`, `vka_tex.c`):** Track bytes of unreferenced images waiting for GPU completion (`g_retiring_bytes`), drain ready `g_after` entries strictly outside `g_fmu` via `vka_after_drain()`, make `PnTexCache.recorded` atomic, and keep `PnTexCache.recorded` unconditionally as the retire floor in `pn_vkb_tex_unref()` until all submission/copy/bindless paths stamp `im->rec_fence`.
2. **Urgent OS trim handling (`vka_dev.c`, `imgmem_plan/allocator.rs`, `vka_tex.c`):** Consume `pn_hal_os_trim_take_urgent()` in `vka_tex_prepare()` outside `g_tmu` to drain completed destructions, release parked empty 64 MiB `iblock` allocations (`vka_imem_trim()`), and trim idle staging blocks (`vka_scratch_trim_urgent()`), then set `g_prune_urgent` under `g_tmu` before calling `pn_vkb_tex_prune()` to bypass the 60/15-frame throttle on both `sweep_dead()` and `measure` (`rt-vk-backend` `texture/limit.rs`).
3. **File-back byte accounting (`vka_tex.c`):** Pass `vka_fileback_bytes()` (weak symbol, gated by startup-cached `DM_VK_IMG_FB_AVAIL`, default `1`) into `PnTexLimitIn.fb_bytes` inside `measure` (`rt-vk-backend` `texture/limit.rs`).
4. **Live-only `MemShadow` diagnostics (`vka_tex.c`):** Call `pn_mem_sh_set_diag(0)` at init when `DM_VK_MEM_SHADOW == 0`, preserving stale-view rejection while dropping the diagnostic archive.
5. **GPU BCn to ASTC 4x4 transcoding hookup (`vka.h`, `vka_dev.c`, `vka_hal.c`, `vka_tex.c`):** Probe `textureCompressionASTC_LDR`, `VK_FORMAT_ASTC_4x4_{UNORM,SRGB}_BLOCK`, and Path B `VK_IMAGE_CREATE_BLOCK_TEXEL_VIEW_COMPATIBLE_BIT` storage views; forward the probed flags to the HAL; route eligible BCn textures through `pn_vkb_astc_dispatch(...)` with a 512-entry pool demotion blacklist ring and automatic fallback to CPU BCn decoding on dispatch failure or incompatible aliasing/copies.

## Details

### 1. Device probes, drain helper, and staging trim (`vka_dev.c`, `vka.h`)

- `vka_dev` (`V`) adds `astc_4x4` and `astc_block_texel`.
- During device setup, `vka_dev.c` probes `f2.features.textureCompressionASTC_LDR`, checks `VK_FORMAT_ASTC_4x4_UNORM_BLOCK` and `VK_FORMAT_ASTC_4x4_SRGB_BLOCK` for `SAMPLED_IMAGE | TRANSFER_SRC | TRANSFER_DST | SAMPLED_IMAGE_FILTER_LINEAR` and `vkGetPhysicalDeviceImageFormatProperties` with `MUTABLE_FORMAT_BIT`, and checks Path B `R32G32B32A32_UINT` storage image support with `MUTABLE_FORMAT_BIT | BLOCK_TEXEL_VIEW_COMPATIBLE_BIT | EXTENDED_USAGE_BIT`.
- `vka_after_drain()` detaches all `g_after` records with `a->fence <= g_done` under `g_fmu`, unlocks `g_fmu`, and executes callbacks strictly outside the lock. It is called from `vka_fence_cpu()` after `g_done` advances and from `vka_tex_prepare()` when `vka_done()` has advanced since the last drain.
- `vka_scratch_trim_urgent(uint64_t idle_cap_bytes)` trims idle staging blocks down to `idle_cap_bytes` through `sblk_trim_cap()`, keeping the normal 64 MiB cap in `sblk_trim()`.
- `vka_dev_teardown()` calls `pn_vkb_astc_destroy()` when `!vka_hung()`. Note: `vka_dev.c` currently keeps the Vulkan device alive for the process lifetime and has no `vkDestroyDevice` call path; `vka_dev_teardown()` provides the hook for future device teardown integration.

### 2. HAL ASTC capability forwarding (`vka_hal.c`, `vka.h`)

- `evaluate_and_store()` forwards `.has_astc_4x4 = V.astc_4x4 != 0` and `.has_astc_block_texel_view = V.astc_block_texel != 0` into `PnHalProbeInput` and stores `prof.bcn_astc_transcode` in `g_hal_bcn_astc`.
- `vka_hal_bcn_astc()` exposes the evaluated decision without changing `vka_hal.h`.

### 3. Empty image-block trimming (`imgmem_plan/allocator.rs`, `vka.h`)

- `vka_imem_trim(int drop_all_empty)` frees parked empty 64 MiB `iblock` allocations across all memory types. When `drop_all_empty != 0` or `pn_hal_live_cache_trim() >= 1` (or in zero-slack mode), the 1-empty-per-type reserve is ignored. `vkFreeMemory` runs strictly outside `g_imu`.

### 4. Retiring bytes, fast-retire, urgent trim, and `MemShadow` (`vka_tex.c`)

- `PnTexCache.retiring` (`crates/rt-texture/src/cache.rs`) tracks the bytes of images unreferenced via `pn_vkb_tex_unref()` until `pn_vkb_tex_image_destroy()` runs (`crates/rt-vk-backend/src/texture/lifetime.rs`). A per-image `retiring` bit prevents double-subtraction or underflow for images destroyed directly on creation error or swap paths.
- `measure` (`rt-vk-backend` `texture/limit.rs`) and the initial `pn_vkb_tex_prune()` check include `g_retiring_bytes` so retiring images remain visible to cache budgeting. Inside the eviction loop, each evicted image subtracts only the live bytes removed in that step to avoid over-evicting while fences remain pending.
- `PnTexCache.recorded` is `_Atomic uint64_t` (acquire/release). `pn_vkb_tex_unref()` intentionally keeps `PnTexCache.recorded` unconditionally as the retire floor (`max(vto_retire_fence(im->last_fence, rec_f), rf)`). Dropping that floor using `im->rec_fence` alone is unsafe until every recorded image user (including `vka_tex_img_samp_rec`, `vka_tex_get`/`ref`, copies, blits, render targets, clears, writebacks, `bc_sync_flush_locked`, `sparse_refresh`, and bindless `g_set` slots) stamps `im->rec_fence`.
- `vka_img.rec_fence` continues to be recorded on `vka_tex_prepare`, `id_view`, `vka_tex_id_view_rec`, and `vka_tex_id_premake_rec` using acquire loads of `PnTexCache.recorded`.
- `vka_tex_id_view_rec()` reads `vka_fence_last()` once per call, validates `pn_mem_sh_use()` before updating `last_frame`, `last_fence`, `rec_fence`, and the view memo slot.
- `vka_tex_init()` calls `pn_mem_sh_set_diag(TEX_LIVE_BOOL(mem_shadow, 0) != 0)` so diagnostic drop history is omitted when `DM_VK_MEM_SHADOW == 0`.
- When `pn_hal_os_trim_take_urgent()` returns true in `vka_tex_prepare()`, it calls `vka_after_drain()`, `vka_imem_trim(level >= 15)`, and `vka_scratch_trim_urgent(level >= 15 ? 0 : (16ULL << 20))` strictly outside `g_tmu`, then sets `g_prune_urgent = 1` under `g_tmu` before calling `pn_vkb_tex_prune()` to bypass the frame throttles on `sweep_dead()`, `measure` (`rt-vk-backend` `texture/limit.rs`), and the dry-prune marker.
- `img_fb_avail_on()` parses `DM_VK_IMG_FB_AVAIL` once via `pn_env_get()` (default `1`) and passes weak `vka_fileback_bytes()` into `PnTexLimitIn.fb_bytes`.

### 5. GPU BCn to ASTC 4x4 hookup (`vka_tex.c`)

- Controlled by `bcn_astc_on()`, which combines `V.astc_4x4`, the startup-cached `DM_VK_BCN_ASTC` override (via `pn_env_get()`), and `vka_hal_bcn_astc()`.
- In `crates/rt-vk-backend/src/texture/images.rs`, eligible textures (checked via `counted_bcn_astc_reason()` and absent from the 512-entry `g_astc_bl` demotion blacklist ring) are created as `VK_FORMAT_ASTC_4x4_UNORM_BLOCK` with `MUTABLE_FORMAT_BIT` and a format list containing `{ASTC_4x4_UNORM, ASTC_4x4_SRGB}` (plus `VK_FORMAT_R32G32B32A32_UINT` for Path B when `V.astc_block_texel` is true, satisfying `VUID-VkImageViewCreateInfo-pNext-01585`). When `V.astc_block_texel` is true, `BLOCK_TEXEL_VIEW_COMPATIBLE_BIT | EXTENDED_USAGE_BIT` and `STORAGE_BIT` are added for Path B; if `STORAGE_BIT` is stripped during format negotiation, both flags and the third format list entry are removed.
- `view_of()` and `view_fmt()` select the `ASTC_4x4_SRGB_BLOCK` or `ASTC_4x4_UNORM_BLOCK` view format when `im->astc_transcode` is set.
- `crates/rt-vk-backend/src/texture/upload/encoded.rs` aligns both staging spans to `max(16, minStorageBufferOffsetAlignment)` and calls `pn_vkb_astc_dispatch(...)`:
  - Path B creates a per-slice `R32G32B32A32_UINT` 2D storage image view (`STORAGE_BIT` usage, 1 layer), dispatches directly into it with `layer = 0`, emits one barrier on the final slice (`emit_barrier = last_slice`), and retires the temporary view via `vka_after`.
  - Path A dispatches all slices into staging spans with one barrier on the final slice, then records `vkCmdCopyBufferToImage` for every slice.
  - When it returns false or support is missing, `astc_demote_locked()` preserves `t.off` (when the pool is still live), blacklists the pool address, replaces `im` with an uncompressed image, and falls through to the existing CPU BCn decode path so no upload is dropped.
- What the GPU writes into an uncompressed image over the same storage (a game's own block compression) is encoded into the ASTC image, too (`crates/rt-vk-backend/src/texture/aliases.rs` `encode_alias`): the written blocks are copied into a buffer, encoded by the compute shader and copied into the image, before the next draw that reads it. The image stays ASTC.
- Non-4x4 `copy_t2t` in `vka_tex_mirror_mip()` blacklists the pool address and demotes the image cleanly to uncompressed; when not immediately re-uploading, `astc_demote_locked()` clears `im->inited = 0` and queues `pn_vkb_tex_read_again(im)` for non-GPU-owned images so the next use re-uploads and transitions out of `UNDEFINED`. Note: `vka_exec.c` is outside this change scope, so pre-`vkCmdCopyImage` demotion for `copy_t2t` should be hooked there at integration time.

## Verification

Host-side checks run with `PYTHONUTF8=1` in the worktree:

- `python scripts/check_c_density.py --base 44896d785c`
- `python scripts/check_knowledge_ledger.py`
- `python scripts/check_no_working_name.py`
- `python scripts/check_no_hotpath_env.py`
- CR byte check (`CR = 0`) on all modified and new files.

On-device Android build and runtime testing are not performed in this step; GPU transcoding output, fast-retire timing, and urgent trim latency should be verified on target hardware.
