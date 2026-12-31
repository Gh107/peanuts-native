# Renderer Phase 0: Capture/Replay on `ShadowBufferPool` and the Discard Census

Checked on 2026-12-16 on the Anbernic RG406V (`Mali-G57 MC4`, system driver `v1.r40p0`, `MaliStock` / `ShadowBufferPool`, `bcn=software`), test app `dev.peanuts.android.test` `0.3.0-core.1.5`. Captures and pictures are game data: they stayed on the device and in a local work folder.

## Capture and replay on `ShadowBufferPool` (task 0.T1)

### What could break

Capture and `nxreplay` were written for placed memory, where guest RAM is the GPU's memory. On `ShadowBufferPool` the GPU reads host-visible copies of the pools (`crates/rt-vk-backend/src/memory/shadow.rs`), filled from guest RAM for pages the CPU wrote, and only copies and image write-backs (`vka_shadow_note_write`) go back to guest RAM.

| Assumption | Effect on `ShadowBufferPool` | Seen on the device |
|---|---|---|
| The replayer's pools are GPU-visible once added (`mtl_pool_add`) | Pools are placed lazily, when the game first takes a GPU address (`mtl_pool_need`, `hle_nvn.c`). The replayer never asked, so nothing was placed. This holds for every memory strategy, not only the shadow pool | Yes: every buffer, index, uniform and storage range "not in placed guest RAM", index draws skipped, GPU time 0.4-0.6 ms per frame. Fixed in `rt-vk-backend diag/host/frame_replay.rs` |
| Guest RAM holds what the GPU last wrote | Shader stores into buffers stay in the shadow copy; capture reads guest RAM | Not seen: "pool blocks after the frame" differ in 2-4 of 100,000+ blocks |
| A warm replay starts from the captured state | The restore writes guest RAM; the shadow takes it at the next sync of pages marked dirty | Not seen: all warm replays give the same digest |
| The live frame equals the captured inputs | Not shadow-specific | Open: see below |

Capture itself works: 7 captures, 0 addresses outside the pools, 0 textures not captured, 0.5-0.65 GB each, 1.2-1.4 s inside the frame.

### Replays (`nxreplay --warm 5 --repeat 3`, `DM_VK_GPU_FLOOR=100`)

| Capture | Before the fix | After the fix: pixels differing from the live frame | Digest over 15 replays | GPU ms, best of 5 warm per process | Spread |
|---|---|---|---|---|---|
| *Mario vs. Donkey Kong*, intro (`mvdk-40`) | exit 1, draws skipped | 377,145 (largest byte difference 13, the whole frame) | one digest | 5.96 / 5.99 / 6.44 | 8.0 % |
| *Super Mario Bros. Wonder*, title (`wonder-40`) | exit 1 | 146,737 (animated logo shine, background stripes) | one digest | 23.08 / 24.70 / 20.94 | 16.3 % |
| *Super Mario Bros. Wonder*, title (`wonder-75`) | exit 1 | 149,609 | one digest | 28.22 / 27.48 / 20.14 | 29.4 % |
| *Super Mario Odyssey*, intro (`smo-95`) | exit 1 | 1,223 (one 72x41 box) | one digest | 3.65 / 3.74 / 3.81 | 4.3 % |
| *Mario vs. Donkey Kong* (`census-mvdk`, with `OP_DISCARD` support) | - | 534,559 | one digest | 4.63 / 4.68 / 4.82 | 4.1 % |
| *Super Mario Bros. Wonder* (`census-wonder`, with `OP_DISCARD` support) | - | 174,999 | one digest | 26.01 / 23.17 / 35.74 | 48.3 % |

Spread = (max - min) / median of the per-process values. Every run exits 1 (`[RED] MISMATCH`).

### Every replay equals the live frame (2026-12-17)

Three causes, each fixed:

| Cause | Seen | Fix |
|---|---|---|
| Images that follow their storage (a video frame the CPU writes while the frame is in flight) were made again at replay from the pool bytes at capture time, which are not what the GPU sampled | moving content differed in every replay | the capture reads every image back as the GPU has it (`rt-vk-backend diag/host/capture.rs`; on a *Super Mario Bros. Wonder* course frame the images read back grew from 297.6 to 313.2 MB) |
| The capture keeps the live run's `DM_VK_PSO_ASYNC=2`, so the replayer made pipelines in the background and skipped their draws | the first replay of each process differed (`N draws (M skipped)`) | `nxreplay` makes every pipeline on the frame path |
| Shader stores (compute dispatches) stay in the shadow pool's copy, not in guest RAM, so the warm restore found nothing to restore | warm replays of gameplay frames with dispatches alternated between two wrong pictures | before each warm replay the shadow copy takes guest RAM again, outside the timing (`rt-vk-backend diag/host/frame_replay.rs`) |

`nxreplay --warm 3 --repeat 2`, profiles made from the same tree (`gen_runtime_profile.py profile`); every one of the 12 replays per capture has the live frame's digest:

| Capture | Exit | GPU ms per replay (range) |
|---|---|---|
| *Mario vs. Donkey Kong*, intro @40 s (read back) | 0 | 5.3-6.3 |
| *Super Mario Bros. Wonder*, title @40 s (read back) | 0 | 22.3-42.2 |
| *Super Mario Bros. Wonder*, course @48 s (read back) | 0 | 42.8-76.0 |
| *Super Mario Bros. Wonder*, course @57 s (read back) | 0 | 41.5-86.7 |
| *Mario vs. Donkey Kong*, intro or title @58 s (read back) | 0 | 2.3-6.0 |
| the same scenes captured before the change (course @48 / @57, intro / title @46 / @58) | 0 each | |

The *Mario vs. Donkey Kong* captures at 46 and 58 s were meant as level frames; the route never got past the intro and the title there (its presses came too early), so they show the intro or the title. Pixel parity, the first half of the 0.T1 exit check, holds on all of them. The second half, a GPU spread of at most 3 %, does not (see Open).

### 2026-12-17 Verification (AYN Odin 3, Adreno 830, Turnip Gen8 V39-patched)

Checked on 2026-12-17 on the AYN Odin 3 (`Adreno 830`, `Turnip Gen8 V39-patched`, `DM_VK_GPU_FLOOR=100`, `dev.peanuts.android.test`) in both standard (`PlacedMap`) and simulated Mali (`DM_VK_FORCE_SHADOW=1`, `DM_VK_FORCE_BCN_FALLBACK=1`, `ShadowBufferPool` + `bcn=software-forced`) modes, using `nxreplay --warm 5 --repeat 3 --no-png` with `<capture_dir>/<title>.profile.bin` auto-discovery:

| Capture | Memory / BCn | Frame | `nxreplay` Exit & Match | Pixels differing | GPU ms, median of 4 warm per process | Spread |
|---|---|---|---|---|---|---|
| *Super Mario Odyssey* (`smo_std`) | `PlacedMap` / `native` | 1576 | Exit 0 (`3/3 MATCH`) | `0` | 0.27 / 0.27 / 0.27 | 0.0 % |
| *Super Mario Odyssey* (`smo_mali`) | `ShadowBufferPool` / `software-forced` | 2273 | Exit 0 (`3/3 MATCH`) | `0` | 5.11 / 5.01 / 5.20 | 3.7 % |
| *The Legend of Zelda: Breath of the Wild* (`botw_std`) | `PlacedMap` / `native` | 1742 | Exit 0 (`3/3 MATCH`) | `0` | 0.66 / 0.66 / 0.66 | 0.0 % |
| *The Legend of Zelda: Breath of the Wild* (`botw_mali`) | `ShadowBufferPool` / `software-forced` | 916 | Exit 0 (`3/3 MATCH`) | `0` | 0.25 / 0.25 / 0.25 | 0.0 % |
| *Mario Kart 8 Deluxe* (`mk8d_std`, cold cache) | `PlacedMap` / `native` | 1567 | Exit 0 (`3/3 MATCH`) | `0` | 2.47 / 2.46 / 2.47 | 0.4 % |
| *Mario Kart 8 Deluxe* (`mk8d_mali`, cold cache) | `ShadowBufferPool` / `software-forced` | 1228 | Exit 0 (`3/3 MATCH`) | `0` | 3.53 / 3.05 / 3.65 | 17.0 % |

### Open

1. Fixed: see "Every replay equals the live frame". Follow-up additions pause other guest threads (`dm_guest_stop_all`) across the capture + live submit window (`nvn_cap_submit_end`), flush `vka_tex_prepare()` and freeze `is_video` re-uploads, track `ShadowBufferPool` writes in `ub_flush()` (`vka_draw.c`) and `rt-vk-backend diag/host/tf.rs`, read authoritative `s->shadow` pages via `vka_shadow_cap_prepare()` / `vka_shadow_cap_page()`, and reset shadow state between warm replays via `vka_shadow_replay_reset()`.
2. **GPU time is not stable on Mali.** `rt-vk-backend diag/host/frame_replay.rs` now reports `median of the warm replays:` alongside `best of the warm replays:`, and `scripts/testlab/corpus.py` prefers `median`. On Mali without `VK_QCOM_queue_perf_hint`, clock scaling still causes spread; longer warm-up or clock control remains open on real Mali hardware.
3. `submits CPU` reads 0.00-0.01 ms because recording runs on the worker thread; `DM_VK_WORKER=0` gives the recording time.
4. **Generic-host profile resolution (fixed):** `rt-vk-backend diag/host/frame_replay.rs` adds `--profile <path>` (forwarded across `--repeat` children) and auto-discovers `<capture_dir>/<title>.profile.bin`, `<exe_dir>/<title>.profile.bin`, or `CAP_HEAD` `DM_PROFILE_PATH` when `DM_PROFILE_PATH` is unset.

## Discard and tiled cache census (task 0.M2)

`nvnCommandBufferDiscardColor` / `DiscardDepthStencil` are recorded as `OP_DISCARD` and `SetTiledCacheAction` as `OP_TILED_CACHE` (see [nvn-objects.md](../../../reference/nvn-objects.md)). The replay renders as before and prints `discard census per frame: ...` in its statistics window (every 300 frames) when a window has any.

### On the RG406V (this branch's test APK)

| Title | Scene | Frames | Discards per frame (colour / depth-stencil) | Tiled cache actions per frame |
|---|---|---|---|---|
| *Mario vs. Donkey Kong* | intro, title | 6,000 | 0 | 0 |
| *Super Mario Bros. Wonder* | title | 4,800 | 0 | 0 |
| *Super Mario Odyssey* | intro, title | 11,400 | 0 | 0 |

### On the AYN Odin 3 (2026-12-17, `dev.peanuts.android.test`)

| Title | Scene | Discards per frame (colour / depth-stencil) | Tiled cache actions per frame |
|---|---|---|---|
| *Super Mario Odyssey* | intro, gameplay | `0.00` | `26.00` (`enable 13.00`, `disable 13.00`) |
| *The Legend of Zelda: Breath of the Wild* | intro | `0.00` | `0.00` |
| *Mario Kart 8 Deluxe* | intro, title | `0.00` | `0.00` |

### From the repository's call counts (`games/*/usage.tsv`, whole route, counted when recorded)

| Title | `DiscardColor` / `DiscardDepthStencil` | `SetTiledCacheAction` per present | `SetTiledCacheTileSize` per present |
|---|---|---|---|
| *The Legend of Zelda: Breath of the Wild* | 0 | 5.46 (20,546 / 3,765) | 2.73 |
| *The Legend of Zelda: Tears of the Kingdom* | 0 | 1.37 (3,702 / 2,704) | 0.68 |
| *Hades*, *Pokemon Scarlet* | 0 | 0 | 0 |

No title with call counts discards. The census of the other route titles needs device runs of those titles.
