# Qualcomm Adreno Hardware Validation Ledger

Qualcomm Adreno GPUs span both `QualcommStock` (`VK_DRIVER_ID_QUALCOMM_PROPRIETARY`, `driver_id = 8`) and Mesa Turnip (`TurnipAdreno`, `driver_id = 18`). Conformance testing covered **six distinct Adreno generations** (`Adreno 720`, `735`, `740`, `750`, `810`, `830`, `840`), paired with Odin 3 `SM8750` ABBA smoke baselines.

## Device conformance summary (Standard and Simulated Mali)

| Device | SoC / API / Hz | GPU & Driver Build | Wave | Mode | Result | `bcn_mask` | `mem_strategy` | `perf.soak` FPS (CPU / GPU ms) | `mem.leak_10k` RSS Delta |
|---|---|---|---|---|---:|---|---|---|---|
| `vivo iPA2693` | `SM8850` / API 37 / `90 Hz` | Adreno 840 (`0x8034a02c`, ID 8) | `0.1.3` | Std | **8/9 PASS** (`mem.leak_10k`) | `0x7f` | `PlacedMap` | **1533.34** (`0.50 / 0.65 ms`) | `+4.94 MiB` (`file=+4.94`, `um_kept=79/79`) |
| `samsung SM-S911B` | `SM8550` / API 37 / `120 Hz` | Adreno 740 (`0x802a4001`, ID 8) | `0.1.4` | Std | **9/9 PASS** (`0` fallback) | `0x7f` | `QualcommStock` / `ExportedAlias` | **235.94** (`2.204 / 4.238 ms`) | `-0.438 MiB` (`um_kept=0/0`, `fg.chain_smoke=-0.012 MiB`) |
| `samsung SM-S948B` | `SM8850` / API 37 / `120 Hz` | Adreno 840 (`0x8034a013`, ID 8) | `0.1.2` | Std | **8/9 PASS** (1 fail) | `0x7f` | `PlacedMap` | **1394.77** (`0.52 / 0.72 ms`) | `+5.03 MiB` (`placed_delta=0 B`, `+12.8 C` soak) |
| `Xiaomi 24129PN74G` | `SM8750` / API 37 / `120 Hz` | Adreno 830 (`0x8032004b`, ID 8) | `0.1.0` | Std | `7/9` (`rt_linger` fail) | `0x7f` | `ExportedAlias` | **306.12** (`1.36 / 3.27 ms`) | `+0.20 MiB` (`0 B`) |
| `Xiaomi 24129PN74G` | `SM8750` / API 37 / `120 Hz` | Adreno 830 (`0x8032004b`, ID 8) | `0.1.0` | SimMali | `7/9` (`rt_linger` fail) | fallback | `ShadowBufferPool` | **301.37** (`1.37 / 3.32 ms`) | `0.00 MiB` (`0 B`) |
| `Xiaomi 24129PN74G` | `SM8750` / API 37 / `120 Hz` | Adreno 830 (`0x8032004b`, ID 8) | `0.1.1` | Std | **9/9 PASS** | `0x7f` | `ExportedAlias` | **426.05** (`0.90 / 2.35 ms`) | `-0.45 MiB` (`0 B`) |
| `Xiaomi 24129PN74G` | `SM8750` / API 37 / `120 Hz` | Adreno 830 (`0x8032004b`, ID 8) | `0.1.1` | SimMali | **9/9 PASS** | `0x00` | `ShadowBufferPool` | **285.29** (`1.44 / 3.51 ms`) | `0.00 MiB` (`0 B`) |
| `Infinix X6878` | `SM7635` / API 36 / `90 Hz` | Adreno 810 (`0x8032004a`, ID 8) | `0.1.0` | Std | `7/9` (`rt_linger` fail) | `0x7f` | `ExportedAlias` | **132.92** (`3.22 / 7.52 ms`) | `+0.13 MiB` (`0 B`) |
| `Infinix X6878` | `SM7635` / API 36 / `90 Hz` | Adreno 810 (`0x8032004a`, ID 8) | `0.1.0` | SimMali | `7/9` (`rt_linger` fail) | fallback | `ShadowBufferPool` | **145.01** (`3.10 / 6.90 ms`) | `0.00 MiB` (`0 B`) |
| `Infinix X6878` | `SM7635` / API 36 / `90 Hz` | Adreno 810 (`0x8032004a`, ID 8) | `0.1.1` | Std | **9/9 PASS** | `0x7f` | `ExportedAlias` | **379.84** (`1.46 / 2.63 ms`) | `-0.32 MiB` (`0 B`) |
| `Infinix X6878` | `SM7635` / API 36 / `90 Hz` | Adreno 810 (`0x8032004a`, ID 8) | `0.1.1` | SimMali | **9/9 PASS** | `0x00` | `ShadowBufferPool` | **110.27** (`3.62 / 9.07 ms`) | `0.00 MiB` (`0 B`) |
| `Infinix X6878` | `SM7635` / API 36 / `90 Hz` | Adreno 810 (`0x8032004a`, ID 8) | `0.1.2` | Std | **9/9 PASS** | `0x7f` | `ExportedAlias` | **368.04** (`1.45 / 2.72 ms`) | `-0.35 MiB` (`0 B`) |
| `Infinix X6878` | `SM7635` / API 36 / `90 Hz` | Adreno 810 (`0x8032004a`, ID 8) | `0.1.2` | SimMali | **9/9 PASS** | `0x00` | `ShadowBufferPool` | **111.07** (`3.26 / 9.00 ms`) | `0.00 MiB` (`0 B`) |
| `OnePlus CPH2691` | `SM8650` / API 37 / `120 Hz` | Adreno 750 (`0x802fa031`, ID 8) | `0.1.1` | Std | **9/9 PASS** | `0x7f` | `ExportedAlias` | **235.01** (`2.89 / 4.26 ms`) | `-2.00 MiB` (`0 B`) |
| `OnePlus CPH2691` | `SM8650` / API 37 / `120 Hz` | Adreno 750 (`0x802fa031`, ID 8) | `0.1.1` | SimMali | **9/9 PASS** | `0x00` | `ShadowBufferPool` | **215.86** (`2.97 / 4.63 ms`) | `0.00 MiB` (`0 B`) |
| **AYN Thor** | `QCS8550` | Adreno 740, Stock | `0.1.4` | Std | **9/9 PASS** | `0x7f` | `ExportedAlias` | **328.61** (`2.27 / 3.04 ms`) | `0.00 MiB` (`um_kept=0/0`) |
| **AYN Thor** | `QCS8550` | Adreno 740, Stock | `0.1.4` | SimMali | **9/9 PASS** (`7` fb) | `0x00` | `ShadowBufferPool` | **318.91** (`2.33 / 3.14 ms`) | `0.00 MiB` (`um_kept=0/0`) |
| **AYN Thor** | `QCS8550` | Adreno 740, Stock | `0.1.2` | Std | **9/9 PASS** | `0x7f` | `ExportedAlias` | **334.34** (`1.98 / 2.99 ms`) | `+1.461 MiB` |
| **AYN Thor** | `QCS8550` | Adreno 740, Stock | `0.1.2` | SimMali | **9/9 PASS** | `0x00` | `ShadowBufferPool` | **333.33** (`2.02 / 3.00 ms`) | `+0.086 MiB` |
| Poco F6 (`24069PC21G`) | `SM8635` / API 34 / `120 Hz` | Adreno 735 (`0x802fa012`, ID 8) | `0.1.1` | Std | **9/9 PASS** | `0x7f` | `ExportedAlias` | **249.34** (`2.22 / 4.01 ms`) | `-0.24 MiB` (`0 B`) |
| Poco F6 (`24069PC21G`) | `SM8635` / API 34 / `120 Hz` | Adreno 735 (`0x802fa012`, ID 8) | `0.1.1` | SimMali | **9/9 PASS** | `0x00` | `ShadowBufferPool` | **251.18** (`2.23 / 3.98 ms`) | `0.00 MiB` (`0 B`) |
| Poco F6 (`24069PC21G`) | `SM8635` / API 34 / `120 Hz` | Adreno 735 (`0x802fa012`, ID 8) | `0.1.2` | Std | **9/9 PASS** | `0x7f` | `ExportedAlias` | **254.06** (`2.20 / 3.94 ms`) | `+0.20 MiB` (`0 B`) |
| Poco F6 (`24069PC21G`) | `SM8635` / API 34 / `120 Hz` | Adreno 735 (`0x802fa012`, ID 8) | `0.1.2` | SimMali | **9/9 PASS** | `0x00` | `ShadowBufferPool` | **246.22** (`2.28 / 4.06 ms`) | `+0.14 MiB` (`0 B`) |
| Poco F6 (`24069PC21G`) | `SM8635` / API 34 / `120 Hz` | Adreno 735 (`0x802fa012`, ID 8) | `0.1.3` (`46e03daf5`) | Std | **9/9 PASS** | `0x7f` | `ExportedAlias` | **228.9** (`2.76 / 4.37 ms`) | `-0.02 MiB` (`0 B`) |
| Poco F6 (`24069PC21G`) | `SM8635` / API 34 / `120 Hz` | Adreno 735 (`0x802fa012`, ID 8) | `0.1.3` (`46e03daf5`) | SimMali | **9/9 PASS** | `0x00` | `ShadowBufferPool` | **240.6** (`2.52 / 4.16 ms`) | `+0.03 MiB` (`0 B`) |
| Poco F6 (`24069PC21G`) | `SM8635` / API 34 / `120 Hz` | Adreno 735 (`0x802fa012`, ID 8) | `0.1.4` (`7011ebca3`) | Std | **9/9 PASS** | `0x7f` | `ExportedAlias` | **220.98** (`2.29 / 4.53 ms`) | `-0.98 MiB` (`0 B`) |
| Poco F6 (`24069PC21G`) | `SM8635` / API 34 / `120 Hz` | Adreno 735 (`0x802fa012`, ID 8) | `0.1.4` (`7011ebca3`) | SimMali | **9/9 PASS** | `0x00` | `ShadowBufferPool` | **225.09** (`2.21 / 4.44 ms`) | `+0.15 MiB` (`0 B`) |
| `vivo V2404` | `SM7550` / API 36 / `60 Hz` | Adreno 720 (`0x802a4001`, ID 8) | `0.1.0` | Std | **8/8 PASS** | `0x7f` | `ExportedAlias` | **194.54** (`2.20 / 5.14 ms`) | `0.00 MiB` (`0 B`) |

## Key engineering observations across Adreno devices

### Adreno 840 (`SM8850`) `PlacedMap` and `mem.leak_10k` behavior (`core-0.1.2`)

On `samsung SM-S948B` (`Android 17` / API 37, `3660 / 11084 MiB` RAM), the stock Qualcomm driver `0x8034a013` now exposes `VK_EXT_map_memory_placed` natively, selecting `QualcommStock` + `PlacedMap` (`quirks=0x0a`, `bcn_mask=0x7f`, `tier=high`, `tex_cache=1024 MiB`, `staging=96 MiB`, `workers=4`). Eight of nine conformance scenarios passed, with `perf.soak` hitting **1394.77 FPS** (`0.519 ms` CPU / `0.717 ms` GPU, `+12.8 C` thermal rise across `4185` frames).

`mem.leak_10k` reported `placed_delta=0 B` yet total RSS grew `+5.03 MiB` (exceeding the `4.00 MiB` pass ceiling). Because `VkDeviceMemory` placed allocations balanced at `0 B`, commit `f5b0a0ec6` added `/proc/self/smaps_rollup` breakdown (`anon`, `file`, `shmem`) plus `vkUnmapMemory` retention counters (`um_kept / um_n`) directly into `mem.leak_10k`. A follow-up `core-0.1.3` run on `vivo iPA2693` (`SM8850`, Adreno 840 `0x8034a02c`, `1533.34 FPS`, `fd_alias_usable: true`) confirmed the exact mechanism: **`rss_delta=4.94 MiB (anon=0.00 file=4.94 shmem=0.00) placed_delta=0 B um_kept=79/79`** — Qualcomm's Stock driver retained all `79` CPU `file` mappings (`79 x 64 KiB`) across `vkUnmapMemory` on `PlacedMap`. Commit `8abfd7cde` updates `rt-gpu-hal`, `vka_hal.c`, `vka_dev.c`, and `vka_readiness.c` to prefer `ExportedAlias` over `PlacedMap` on `QualcommStock` when `fd_alias` is usable (retaining `DM_VK_FD_ALIAS=0` opt-out and leaving `TurnipAdreno` on `PlacedMap`).

### Adreno 735 (`SM8635`) Stock prewarm threshold vs Turnip

In Poco F6 field playtests ([playtests-and-builds.md](playtests-and-builds.md)), comparing Stock Qualcomm `Vulkan 1.3.128` (`512.762.18`, `af856151b0`) against `Turnip-Peanuts-A6xx-A7xx-2648b2059f` highlighted a real driver boundary:

1. `QualcommStock` automatically disables background pipeline prewarm (`DM_VK_PREWARM=0`, `prewarm: off`) on driver versions below `512.800`, keeping all `285` recorded pipeline keys from compiling ahead of gameplay on *Sonic x Shadow Generations* so the main thread skipped draws while compiling `231` pipelines asynchronously.
2. `TurnipAdreno` (`Mesa 27.0.0-devel`, Vulkan `1.4.367`) enabled `PlacedMap` (`quirks=0x0c`), prewarmed `33` pipelines ahead in `0.0 s`, and shifted the thermal/power ceiling cleanly until CPU thermal throttling (`throttle red`: big/prime cores dropped from `2803 / 3014 MHz` to `1401 / 1324 MHz`).
3. On `core-0.1.4` (`7011ebca3`), a `40+ min` Poco F6 comparison on *NieR:Automata The End of YoRHa Edition* (`0100B8E016F76000`) measured **`32.9 FPS` median** (`4.2..60.3`, GPU busy p50 **`16.5 ms`** median, `0` `[RED]`) on `Turnip-Peanuts-A6xx-A7xx-2648b2059f` vs **`25.4 FPS` median** (`3.6..60.1`, GPU busy p50 **`25.0 ms`** median / `42.6 ms` max, `0` `[RED]`) on `Turnip 27.0.0-R2`.

### Odin 3 (`SM8750`) and AYN Thor (`QCS8550`) ABBA baseline telemetry

Automated smoke harness upgrades in PR #14 (`393e89f82`, [device_smoke.py](../../../../scripts/device_smoke.py)) captured power, thermal, RSS, and p99 frame baselines on both devices:

- **AYN Thor (`QCS8550`, Adreno 740):** Disabling periodic KGSL clock-floor beats (`PN_GPU_FLOOR_BEAT=0`) dropped *Super Mario Odyssey* average wattage from **`3.65 W`** to **`2.58 to 2.71 W`** at **`59.8 FPS`**, matching early `v0.1.5-1` thermals.
- **Odin 3 (`SM8750`, Adreno 830, `Turnip_Gen8_V39-patched`) Cascade Kingdom ABBA & Bisect:** `core-v2` tracked flat against `v0.2.1-1`, whereas `v0.1.5-1 -> v0.2.1-1` had added `+456 MiB` peak RSS (`2,334.8 -> 2,907.9 MiB`), `+29` barriers/frame (`87 -> 114..116`), and `+3..5` render passes (`54 -> 57..59`). Follow-up switch & tag bisect isolated three root commits:
  1. `ef89eeda` (`v0.1.6-1`): `pcl_open()` keeps the entire `237.7 MB` `.bin.parts` `g_pcl` cache resident all session (`DM_VK_GPL=0` dropped RSS by `-442.4 MiB` and kgsl maps by `-1,096`: `1,863 -> 767`), while cold `pp_prepare()` spiked to `~12.7 W` / `8.86 GiB` RSS compiling `30,397` programs on `4` threads. Fixed via idle `g_pcl` reclaim and adaptive `pp_prepare()` thread/thermal pacing (`0abcb2ebb`).
  2. `213133f6` (`v0.1.7-1`): lowering `DM_VK_CHUNK` / `DM_VK_CHUNK_PASS` from `600` to `150` split passes/submissions (`2.0 -> 5.3..7.0` submits/frame; `DM_VK_CHUNK=600 DM_VK_CHUNK_PASS=600` restored `2.0` submits, `107` passes, `3.30 -> 3.10 ms` replay CPU).
  3. `dbce66e8` (`v0.1.9-1`): unconditional `ALL_COMMANDS -> TRANSFER_WRITE` pre-copy barrier at the start of `ub_flush()` added `+24` barriers/frame (`90 -> 114`). Fixed via submission read-range tracking to elide redundant pre-copy barriers when untouched (`03020fd4d`), later refined with adaptive auto-backoff (`dd07ec5d4`) after `core-0.1.4` Odin 3 verification (`fa192c38c`) showed `167105bac` reclaiming `453.3 MiB` of idle `g_pcl` parts at `61 s` (`-856 MiB` steady SMO RSS, `3,302 -> 2,428..2,464 MiB`, `p95 17.75 -> 17.51 ms`, `4.93 -> 4.54 W`) while SMO's in-place UBO updates overlapped `83.3%` of `ub_flush()` calls. Commit `2f45799e8` also caps unmatched `.bin.parts` stamp-mismatch retention (`237.7 -> 475.3 MiB`) at `192 MiB` unless overridden.
- **Retroid Pocket G2 (`SG6275P`, Adreno 735, Turnip T30) SMO Cap Kingdom ABBA (`v0.1.5-1` vs `v0.2.1-1`):** Confirmed higher full barriers (`128.6 -> 164.9/frame`) and render passes (`83.5 -> 88.8/frame`) on `0.2.1-1`, with lower per-frame GPU (`-46%`, or `-26%` at `900` vs `950 MHz`) and recording CPU (`-11%` / `-15%`) and flat `mJ/frame` (`89.6 -> 91.0 mJ`).
- **AYN Thor (`QCS8550`) Qualcomm Stock GWP-ASan `vkCmdPushDescriptorSetKHR` UAF:** Under forced GWP-ASan sampling, `perf.soak` reproduced `[GWP-ASan]: Use After Free, 40 bytes into a 336-byte allocation` (`vulkan.adreno.so+0x1eb924 <- qglinternal::vkCmdPushDescriptorSetKHR+220`, alloc & free at `+68` on the same thread) `6/6` times; `DM_VK_ENC=0` (`3/3` on `vk-replay`) and `DM_VK_DESC_LOCK=0/1` (`3/3`) still hit it, while `DM_VK_PUSH_DESC=0` avoids push descriptors cleanly.
