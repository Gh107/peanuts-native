# Fast-Retire, Urgent VRAM Trim, File-Back Accounting, and GPU BCn to ASTC 4x4 Hookup

## Summary

This change integrates five coordinated texture and VRAM lifecycle improvements in `engine/gfx/vk_android/`:

1. **Retiring-bytes accounting and fast-retire (`vka_dev.c`, `vka_tex.c`):** Track bytes of unreferenced images waiting for GPU completion (`g_retiring_bytes`), drain ready `g_after` entries strictly outside `g_fmu` via `vka_after_drain()`, stamp `im->rec_fence` on actual recorded uses, and avoid waiting for unrelated `g_recorded_fence` advances when retiring clean images.
2. **Urgent OS trim handling (`vka_dev.c`, `vka_imgmem.c`, `vka_tex.c`):** Consume `pn_hal_os_trim_take_urgent()` inside `vka_tex_prune_locked()` to bypass the 60/15-frame throttle on both `img_dead_sweep_locked()` and `img_limit_update()`, drain completed destructions, release parked empty 64 MiB `iblock` allocations (`vka_imem_trim()`), and trim idle staging blocks (`vka_scratch_trim_urgent()`).
3. **File-back byte accounting (`vka_tex.c`):** Pass `vka_fileback_bytes()` (weak symbol, gated by startup-cached `DM_VK_IMG_FB_AVAIL`, default `1`) into `PnTexLimitIn.fb_bytes` inside `img_limit_update()`.
4. **Live-only `MemShadow` diagnostics (`vka_tex.c`):** Call `pn_mem_sh_set_diag(0)` at init when `DM_VK_MEM_SHADOW == 0`, preserving stale-view rejection while dropping the diagnostic archive.
5. **GPU BCn to ASTC 4x4 transcoding hookup (`vka.h`, `vka_dev.c`, `vka_hal.c`, `vka_tex.c`):** Probe `textureCompressionASTC_LDR`, `VK_FORMAT_ASTC_4x4_{UNORM,SRGB}_BLOCK`, and Path B `VK_IMAGE_CREATE_BLOCK_TEXEL_VIEW_COMPATIBLE_BIT` storage views; forward the probed flags to the HAL; route eligible BCn textures through `vka_bcn_astc_dispatch(...)` with a 512-entry pool demotion blacklist ring and automatic fallback to CPU BCn decoding on dispatch failure or incompatible aliasing/copies.

## Details

### 1. Device probes, drain helper, and staging trim (`vka_dev.c`, `vka.h`)

- `vka_dev` (`V`) adds `astc_4x4` and `astc_block_texel`.
- During device setup, `vka_dev.c` probes `f2.features.textureCompressionASTC_LDR`, checks `VK_FORMAT_ASTC_4x4_UNORM_BLOCK` and `VK_FORMAT_ASTC_4x4_SRGB_BLOCK` for `SAMPLED_IMAGE | TRANSFER_DST | SAMPLED_IMAGE_FILTER_LINEAR` and `vkGetPhysicalDeviceImageFormatProperties` with `MUTABLE_FORMAT_BIT`, and checks Path B `R32G32B32A32_UINT` storage image support with `MUTABLE_FORMAT_BIT | BLOCK_TEXEL_VIEW_COMPATIBLE_BIT | EXTENDED_USAGE_BIT`.
- `vka_after_drain()` detaches all `g_after` records with `a->fence <= g_done` under `g_fmu`, unlocks `g_fmu`, and executes callbacks strictly outside the lock. It is called from `vka_fence_cpu()` after `g_done` advances and from `vka_tex_prepare()` when `vka_done()` has advanced since the last drain.
- `vka_scratch_trim_urgent(uint64_t idle_cap_bytes)` trims idle staging blocks down to `idle_cap_bytes` through `sblk_trim_cap()`, keeping the normal 64 MiB cap in `sblk_trim()`.
- `vka_dev_teardown()` calls weak `vka_bcn_astc_destroy()` when `!vka_hung()`. Note: `vka_dev.c` currently keeps the Vulkan device alive for the process lifetime and has no `vkDestroyDevice` call path; `vka_dev_teardown()` provides the hook for future device teardown integration.

### 2. HAL ASTC capability forwarding (`vka_hal.c`, `vka.h`)

- `evaluate_and_store()` forwards `.has_astc_4x4 = V.astc_4x4 != 0` and `.has_astc_block_texel_view = V.astc_block_texel != 0` into `PnHalProbeInput` and stores `prof.bcn_astc_transcode` in `g_hal_bcn_astc`.
- `vka_hal_bcn_astc()` exposes the evaluated decision without changing `vka_hal.h`.

### 3. Empty image-block trimming (`vka_imgmem.c`, `vka.h`)

- `vka_imem_trim(int drop_all_empty)` frees parked empty 64 MiB `iblock` allocations across all memory types. When `drop_all_empty != 0` or `pn_hal_live_cache_trim() >= 1` (or in zero-slack mode), the 1-empty-per-type reserve is ignored. `vkFreeMemory` runs strictly outside `g_imu`.

### 4. Retiring bytes, fast-retire, urgent trim, and `MemShadow` (`vka_tex.c`)

- `g_retiring_bytes` tracks the bytes of images unreferenced via `unref_locked()` until `img_destroy()` runs. A per-image `retiring` bit prevents double-subtraction or underflow for images destroyed directly on creation error or swap paths.
- `img_limit_update()` and the initial `vka_tex_prune_locked()` check include `g_retiring_bytes` so retiring images remain visible to cache budgeting. Inside the eviction loop, each evicted image subtracts only the live bytes removed in that step to avoid over-evicting while fences remain pending.
- `vka_img.rec_fence` is stamped with `g_recorded_fence` on actual recorded uses (`vka_tex_prepare`, `id_view`, `vka_tex_id_view_rec`, and `vka_tex_id_premake_rec`). `unref_locked()` retires at `max(im->last_fence, im->rec_fence, rf)`, falling back to `g_recorded_fence` only when `im->rec_fence == 0`, `im->rw_pend != 0`, or `g_nbc_sync != 0`.
- `vka_tex_id_view_rec()` reads `vka_fence_last()` once per call, updates `last_frame`, `last_fence`, and `rec_fence` consistently with `pn_mem_sh_use()`, and validates `pn_mem_sh_use()` before populating the view memo slot.
- `bindless_init_once()` calls `pn_mem_sh_set_diag(TEX_LIVE_BOOL(mem_shadow, 0) != 0)` so diagnostic drop history is omitted when `DM_VK_MEM_SHADOW == 0`.
- When `pn_hal_os_trim_take_urgent()` returns true in `vka_tex_prune_locked()`, it calls `vka_after_drain()`, `vka_imem_trim(level >= 15)`, `vka_scratch_trim_urgent(level >= 15 ? 0 : (16ULL << 20))`, and bypasses the frame throttles on `img_dead_sweep_locked()`, `img_limit_update()`, and the dry-prune marker.
- `img_fb_avail_on()` parses `DM_VK_IMG_FB_AVAIL` once via `pn_env_get()` (default `1`) and passes weak `vka_fileback_bytes()` into `PnTexLimitIn.fb_bytes`.

### 5. GPU BCn to ASTC 4x4 hookup (`vka_tex.c`)

- Controlled by `bcn_astc_on()`, which combines `V.astc_4x4`, the startup-cached `DM_VK_BCN_ASTC` override (via `pn_env_get()`), and `vka_hal_bcn_astc()`.
- In `img_create_()`, eligible textures (checked via `pn_tex_bcn_astc_eligible()` and absent from the 512-entry `g_astc_bl` demotion blacklist ring) are created as `VK_FORMAT_ASTC_4x4_UNORM_BLOCK` with `MUTABLE_FORMAT_BIT` and a format list containing `{ASTC_4x4_UNORM, ASTC_4x4_SRGB}`. When `V.astc_block_texel` is true, `BLOCK_TEXEL_VIEW_COMPATIBLE_BIT | EXTENDED_USAGE_BIT` and `STORAGE_BIT` are added for Path B.
- `view_of()` and `view_fmt()` select the `ASTC_4x4_SRGB_BLOCK` or `ASTC_4x4_UNORM_BLOCK` view format when `im->astc_transcode` is set.
- `upload_bcn_astc()` calls weak `vka_bcn_astc_dispatch(...)`:
  - Path B creates a per-slice `R32G32B32A32_UINT` storage image view (`STORAGE_BIT` usage), dispatches directly into it, emits one barrier on the final slice (`emit_barrier = last_slice`), and retires the temporary view via `vka_after`.
  - Path A dispatches all slices into staging spans with one barrier on the final slice, then records `vkCmdCopyBufferToImage` for every slice.
  - On any non-zero return or missing support, `astc_demote_locked()` blacklists the pool address, replaces `im` with an uncompressed image, and falls through to the existing CPU BCn decode path so no upload is dropped.
- Non-4x4 `copy_t2t` in `vka_tex_mirror_mip()` and BC alias matches in `bc_alias_astc_check_locked()` blacklist the pool address and demote the image cleanly to uncompressed.

## Verification

Host-side checks run with `PYTHONUTF8=1` in the worktree:

- `python scripts/check_c_density.py --base 44896d785c`
- `python scripts/check_knowledge_ledger.py`
- `python scripts/check_no_working_name.py`
- `python scripts/check_no_hotpath_env.py`
- CR byte check (`CR = 0`) on all modified and new files.

On-device Android build and runtime testing are not performed in this step; GPU transcoding output, fast-retire timing, and urgent trim latency should be verified on target hardware.
