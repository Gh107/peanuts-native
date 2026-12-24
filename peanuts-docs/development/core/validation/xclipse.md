# Samsung Exynos / Xclipse 940 and 950 Validation Ledger

Samsung Exynos 2400 (`s5e9945`, Galaxy S24 FE `SM-S731B`, `7204 MiB` total RAM, `120 Hz`) validated two completely different driver stacks on the exact same phone across all three core waves: Samsung's system **SPAL** (`Samsung Proprietary driver 0x6403003`, `driver_id = 21`) and **Mesa RADV** (`Mesa 27.0`). Because RADV replaces Android's system Vulkan driver inside the game launch container while SPAL runs inside both the Conformance APK and default driver mode, Xclipse became the proving ground for hybrid per-format BCn probing, low-RAM budget clamping, and host-event timeline timeout handling.

## Conformance progression on Samsung `SM-S731B` (SPAL `0x6403003`)

| Wave | Mode | Result | `bcn_mask` / Capabilities | `mem_strategy` | `perf.soak` FPS (CPU / GPU ms) | `mem.leak_10k` Delta | `fg.chain_smoke` Delta |
|---|---|---|---|---|---|---:|---:|
| `0.1.0` (run 1) | Std | `7/8` (`fg.chain_smoke` FAIL) | `sw_fallback=1` (`7/7` BC1-BC7) | `ShadowBufferPool` | **243.82** (`1.95 / 4.10 ms`) | `0.00 MiB` (`0 B`) | `+4.16 MiB` (over `4.0 MiB` cap) |
| `0.1.0` (run 2) | Std | **8/8 PASS** | `sw_fallback=1` (`7/7` BC1-BC7) | `ShadowBufferPool` | **286.90** (`1.68 / 3.49 ms`) | `-0.02 MiB` (`0 B`) | `+3.84 MiB` (`native=1 dummy=1`) |
| `0.1.1` | Std | **9/9 PASS-FALLBACK** | `0x00` (before SPAL hybrid mask fix), `tier=mid`, `quirks=0x338` | `ShadowBufferPool` | **281.94** (`1.78 / 3.55 ms`) | `0.00 MiB` (`0 B`) | `+3.86 MiB` (`slope 1.93 MiB`) |
| `0.1.1` | SimMali | **9/9 PASS-FALLBACK** | `0x00`, `tier=mid`, `quirks=0x338` | `ShadowBufferPool` | **244.98** (`2.14 / 4.08 ms`) | `0.00 MiB` (`0 B`) | `+3.23 MiB` (`slope 1.43 MiB`) |
| `0.1.2` | Std | **9/9 PASS-FALLBACK** | **`0x07` hybrid (`BC1-BC3` HW, `BC4-BC7` SW)**, `tier=mid` | `ShadowBufferPool` | **254.20** (`1.93 / 3.93 ms`) | `0.00 MiB` (`0 B`) | `+3.85 MiB` (`slope 1.93 MiB`) |
| `0.1.2` | SimMali | **9/9 PASS-FALLBACK** | `0x00`, `tier=mid`, `quirks=0x338` | `ShadowBufferPool` | **248.71** (`2.02 / 4.02 ms`) | `0.00 MiB` (`0 B`) | `+3.85 MiB` (`slope 1.93 MiB`) |

## Conformance on Samsung `SM-F766B` (Exynos 2500, Xclipse 950, SPAL `0x6403011`)

| Build | Mode | Result | `bcn_mask` / Capabilities | `mem_strategy` | `perf.soak` FPS (CPU / frame ms) | `mem.leak_10k` Delta | `fg.chain_smoke` Delta |
|---|---|---|---|---|---|---:|---:|
| `core-0.1.6` | Std | **12/12 PASS** (`8` on fallback paths) | `0x07` hybrid (`BC1-BC3` HW, `BC4-BC7` SW), `tier=high`, `quirks=0x1130` | `ShadowBufferPool` | **267.8** (`2.12 / 3.73 ms`) | `0.00 MiB` (`0 B`) | `+0.11 MiB` (`native=1 dummy=1`) |
| `core-0.1.6` | SimMali | **12/12 PASS** (`10` on fallback paths) | `0x00`, `tier=high`, `quirks=0x1130` | `ShadowBufferPool` | **268.2** (`2.08 / 3.73 ms`) | `0.00 MiB` (`0 B`) | `+0.10 MiB` (`native=0 dummy=1`) |

## Key engineering breakthroughs verified on Exynos 2400

### Hybrid per-format BCn (`bcn_mask = 0x07`) without full `textureCompressionBC`

Samsung SPAL does not advertise the monolithic `VkPhysicalDeviceFeatures.textureCompressionBC` flag, yet supports `BC1`, `BC2`, and `BC3` optimal-tiling sampling natively in Vulkan. Before `a3d17d017` and `c98f95aad`, Peanuts forced all `7` BCn formats through software CPU decoding whenever `textureCompressionBC` was `0`. Probing each format individually via `vkGetPhysicalDeviceFormatProperties` unlocked hybrid execution (`bcn_mask = 0x07`) on `SM-S731B` in `core-0.1.2` (`media_1797273492140_5956b21d.json`): `BC1` to `BC3` upload directly to GPU memory while only `BC4` to `BC7` fall back cleanly to Rust software decoding.

### SPAL vs Mesa RADV `27.0` real gameplay parity (*Batman: Arkham Asylum*)

Four real gameplay logs on `SM-S731B` (`2053 to 2875 MiB` free RAM at launch out of `7204 MiB` total) tracked Xclipse behavior across `0.1.0`, `0.1.1`, and `0.1.2`:

| Wave | Driver Stack | HAL / Memory Strategy / BCn | Prewarm Keys | Gameplay FPS Range | `[RED]` Count | Outcome |
|---|---|---|---|---|---|---|
| `0.1.0` | Mesa RADV `27.0` | `XclipseRadv` / `PlacedMap` / `bcn=native` (`quirks=0x8`) | `402` (`0.1 s`) | `26.6 to 60.0 FPS` (`52 FPS` Joker, `35 FPS` floor) | `1` (`timeline probe 2 s`) | Playable (`4.5 W`); patchy ground texture artifact reported |
| `0.1.0` | SPAL (`system`) | `XclipseRadv` / `ShadowBufferPool` / `bcn=software` (`quirks=0x38`) | `764` | `1.4 to 60.0 FPS` (stall late in run) | `0` | Booted cleanly under shadow pool fallback |
| `0.1.1` | Mesa RADV `27.0` | `XclipseRadv` / `PlacedMap` / `bcn=native (0x7f)` (`quirks=0x108`) | `393` (`0.1 s`) | `27.9 to 60.0 FPS` | `1` (`timeline probe 2 s`) | Adaptive HAL active (`tier=1`); only timeline probe `[RED]` left |
| `0.1.1` | SPAL (`system`) | `XclipseRadv` / `ShadowBufferPool` / `bcn=software (0)` (`quirks=0x338`) | `667` | `5.4 to 60.0 FPS` | `0` | Early `0.1.1` still hit software BCn across all 7 formats |
| `0.1.2` | Mesa RADV `27.0` | `XclipseRadv` / `PlacedMap` / `bcn=native (0x7f)` (`quirks=0x108`) | cold start (`0` keys) | `25.6 to 59.7 FPS` (`58.3` steady late) | **`0`** | Clean run after `b1a76da6d` skipped blocking RADV host-event probe |
| `0.1.2` | SPAL (`system`) | `XclipseRadv` / `ShadowBufferPool` / `bcn=partial (0x7)` (`quirks=0x338`) | `441` (`4` threads) | `27.0 to 60.0 FPS` (`32 FPS`, `2.9 W`, `0.8 GB`) | **`0`** | Clean ground textures; `243 MiB` image cache across `652` textures |

### `MidRange` image cache threshold calibration

At `2124 to 2344 MiB` free RAM on `SM-S731B`, an earlier `1536 MiB` `MidRange` tightening check was updated in `46d188268` so `MidRange` (`4` to `8 GiB` total RAM) keeps its `768 MiB` ceiling down to `1024 MiB` free RAM and only tightens to `512 MiB` when `MemAvailable < 1024 MiB` or Linux PSI memory pressure triggers (`HighEnd` retains the `1536 MiB` threshold).

## Tester reports

The six *Batman: Arkham Asylum* logs in the table above (`core-0.1.0` to `core-0.1.2`, Samsung system driver and Mesa
RADV 27.0) and the conformance runs at the top of this page are the Xclipse 940 reports so far. The first reports from an
Xclipse 950 came in on 2026-12-24. All reports in date order are in [tester-reports.md](tester-reports.md).

| Date | Game | Device | Driver | Build | Symptom | Finding | Status | Evidence |
|---|---|---|---|---|---|---|---|---|
| 2026-12-24 | *The Legend of Zelda: Breath of the Wild* (`01007EF00011E000`, `1.6.0`), 2 runtime logs and the build log | Samsung Galaxy Z Flip7 (`SM-F766B`, Exynos 2500 `s5e9955`, Xclipse 950, `11,209 MB` RAM, Android 17 / API 37) | Samsung's system driver (SPAL `25.3.17`, `0x6403011`, ID `21`, Vk `1.3.304`) | `core-0.1.6` (`0.3.0.6-core.1.6`, `24ce8a91a101`) | the game crashes while its shaders are prepared | the build is clean (19,420 shaders, `8 min 32 s`). The first start ends after `6.5` minutes of the preparing step, past program 14,273 of 17,176, in `SIGSEGV` (read of `0x8`) at `vulkan.samsung.so+0x1e71098`; the second leaves out the 2 programs of that moment and ends after 15 s at another place, `+0x22181f4`. No game frame in either. Each part of the shader cache is written with `0.0 MiB` | open: a crash in Samsung's shader compiler. Since then the compiles are one at a time with this driver, and the preparing step ends where the driver keeps nothing of it ([rendering.md](../../../reference/rendering.md#the-drivers-shader-compiler-crashes-at-every-start-android)); not re-run with a later build | none |
| 2026-12-24 | *The Legend of Zelda: Breath of the Wild* (`01007EF00011E000`, `1.6.0`), runtime log | Samsung Galaxy Z Flip7 (`SM-F766B`, Exynos 2500 `s5e9955`, Xclipse 950, `11,209 MB` RAM, Android 17 / API 37) | Mesa RADV `27.0.0-devel` (`git-1fb017bd6f`, ID `3`, Vk `1.4.368`) | `core-0.1.6` (`0.3.0.6-core.1.6`, `24ce8a91a101`) | Link and other figures are missing for a long time; a grid on the water (the pictures of the grid are of the app `0.2.1`, not of this build) | `9` minutes, `28.7 fps` avg (`1% low 16`, 60 fps cap), `80` stutters, `3.7 W`. All 17,176 programs prepared in `83 s`. With more than 1,400 draws `24 fps` in the median, recording `29.9 ms` (`23.0 ms` in draws), GPU busy p50 `24.5 ms`. RADV needed more than a second for 103 shaders of the vertex stage (most `3` to `5 s`, two `25.3 s`): 204 pipelines in the background took `469 s` together, the longest was ready `193 s` after its first draw, up to 115 waited, and `359,814` draws were left out meanwhile; one frame stood still for `18 s`. Memory is `PlacedMap`, `bcn=0x7f`. [RED] lines: storage buffers of 1,872 bytes bound with 1,536 | playable, open: the long compiles, which explain the missing figures. The grid has no explanation in this log | none |
| 2026-12-24 | *Super Mario Bros. Wonder* (`010015100B514000`, `1.2.1`), runtime log and build log | Samsung Galaxy Z Flip7 (`SM-F766B`, Exynos 2500 `s5e9955`, Xclipse 950, `11,209 MB` RAM, Android 17 / API 37) | Samsung's system driver (SPAL `25.3.17`, `0x6403011`, ID `21`, Vk `1.3.304`) | `core-0.1.6` (`0.3.0.6-core.1.6`, `24ce8a91a101`) | none, no wrong picture | the build is clean (12,817 shaders, `3 min 26 s`). `10` minutes, `55.8 fps` avg (`1% low 23`, 60 fps cap), `98` stutters, `3.2 W`; recording `9.6 ms` with 300 to 700 draws, GPU busy p50 `10.8 ms`. The preparing step takes `277 s`, but the driver gives nothing back to keep: 24 parts with `0.0 MiB`, `52` bytes in the main one. 976 shader parts that counted as prepared took `5.7 s` in play, the longest `88 ms`. One [RED] line: no `samplerFilterMinmax` | playable; open: with Samsung's driver the preparing step saves nothing for play or for the next start | none |
| 2026-12-24 | conformance (`peanuts-conformance/2`), Standard and SimMali | Samsung Galaxy Z Flip7 (`SM-F766B`, Exynos 2500 `s5e9955`, Xclipse 950, `11,209 MB` RAM, Android 17 / API 37) | Samsung's system driver (SPAL `25.3.17`, `0x6403011`, ID `21`, Vk `1.3.304`) | `core-0.1.6` (`0.3.0.6-core.1.6`, `24ce8a91a101`) | none | `12/12 PASS` in both modes (`8` and `10` on fallback paths, `12.586` and `12.576 s`), `perf.soak` `267.8` and `268.2 fps`; the table above has the rest | clean pass | none |
