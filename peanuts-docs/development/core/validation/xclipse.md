# Samsung Exynos / Xclipse 940 Validation Ledger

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
RADV 27.0) and the conformance runs at the top of this page are all the Xclipse reports so far. No Xclipse tester report
has come in for `core-0.1.3` or later. All reports in date order are in [tester-reports.md](tester-reports.md).
