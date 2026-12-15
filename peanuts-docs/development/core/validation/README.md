# Core Architecture Validation and Field-Testing Ledger

This directory records the hardware conformance runs, multi-GPU driver telemetry, on-device build logs, and real-game playtests collected across the `core-0.1.0`, `core-0.1.1`, `core-0.1.2`, and pre-`core-0.1.3` validation waves on the Peanuts Native test build (`dev.peanuts.android.test` / `dev.peanuts.android.conformance`).

The validation corpus captured during these waves comprises **32 hardware Conformance JSON reports**, **17 playtest and diagnostic logs**, **5 on-device build-log bundles**, **1 full gameplay telemetry report** (*The Legend of Zelda: Breath of the Wild*), and automated AYN Thor / Odin 3 ABBA baseline captures ([device_smoke.py](../../../../scripts/device_smoke.py)).

## Master hardware and driver conformance matrix

Every device below ran the 9-scenario Conformance APK (`hal.probe`, `hal.adaptive`, `mem.alias`, `mem.leak_10k`, `tex.rgba_bcn`, `tex.rt_linger`, `rg.coalesce`, `perf.soak`, `fg.chain_smoke`) across real hardware backends and, where tested, Simulated Mali stress mode (`forceShadow` + `forceBcnFallback` + `forceNoNullDesc`):

| Device Model | SoC | GPU & Driver (Latest Wave) | HAL Backend & Memory Strategy | Latest Result (`core-0.1.1` / `core-0.1.2`) | Best Native `perf.soak` FPS | Notes |
|---|---|---|---|---|---|---|
| **AYN Thor** | `QCS8550` | Adreno 740, Qualcomm Stock | `QualcommStock` / `ExportedAlias` | **9/9 PASS** (`core-0.1.2`, Std & SimMali) | `334.34 FPS` (`0.574 W`) | Baseline smoke device; SMO power `2.58 to 2.71 W` at `59.8 FPS` |
| **Odin 3** | `SM8750` | Adreno 830 | `QualcommStock` / `PlacedMap` | SMO ABBA baseline (`393e89f82`) | - | Cascade Kingdom ABBA parity vs `v0.2.1-1` and `v0.1.5-1` |
| **Samsung `SM-S948B`** | `SM8850` | Adreno 840, Qualcomm `0x8034a013` (ID 8) + Turnip T30 | `QualcommStock` / `PlacedMap` (`0.1.2`) | **8/9 PASS**, `1 FAIL` (`mem.leak_10k`) | `1394.77 FPS` (`0.52 / 0.72 ms`) | `placed_delta=0 B`, `rss_delta=+5.03 MiB`; BotW `59.86 FPS` on Turnip T30 |
| **`vivo iPA2693`** | `SM8850` | Adreno 840, Qualcomm `0x8034a02c` (ID 8) | `QualcommStock` / `PlacedMap` (`0.1.3`); `ExportedAlias` (`8abfd7cde`) | **8/9 PASS**, `1 FAIL` (`mem.leak_10k`, `0.1.3`) | `1533.34 FPS` (`0.50 / 0.65 ms`) | `file=+4.94 MiB`, `um_kept=79/79`; resolved via `ExportedAlias` preference (`8abfd7cde`) |
| **Xiaomi `24129PN74G`** | `SM8750` | Adreno 830, Qualcomm `0x8032004b` (ID 8) | `QualcommStock` / `ExportedAlias` | **9/9 PASS** (`core-0.1.1`, Std & SimMali) | `426.05 FPS` (`0.90 / 2.35 ms`) | Recovered from `0.1.0` `tex.rt_linger` UNORM rounding failure |
| **OnePlus `CPH2691`** | `SM8650` | Adreno 750, Qualcomm `0x802fa031` (ID 8) | `QualcommStock` / `ExportedAlias` | **9/9 PASS** (`core-0.1.1`, Std & SimMali) | `235.01 FPS` (`2.89 / 4.26 ms`) | `bcn_mask=0x7f`, `tier=high`, `quirks=0x6a`, `0 B` placed leak |
| **Poco F6 (`24069PC21G`)** | `SM8635` | Adreno 735, Qualcomm `0x802fa012` (ID 8) + Turnip `2648b2059f` | `QualcommStock` / `ExportedAlias` | **9/9 PASS** (`core-0.1.2`, Std & SimMali) | `254.06 FPS` (`2.20 / 3.94 ms`) | Tested end-to-end on *Sonic x Shadow Generations* (Turnip & Stock) |
| **Infinix Note 60 Pro (`X6878`)** | `SM7635` | Adreno 810, Qualcomm `0x8032004a` (ID 8) | `QualcommStock` / `ExportedAlias` | **9/9 PASS** (`core-0.1.2`, Std & SimMali) | `379.84 FPS` (`1.46 / 2.63 ms`, `0.1.1`); `368.04 FPS` (`0.1.2`) | Exposed `MidRange` `< 1536 MiB` vs `< 1024 MiB` cache cap & direct-split import bug |
| **`vivo V2404`** | `SM7550` | Adreno 720, Qualcomm `0x802a4001` (ID 8) | `QualcommStock` / `ExportedAlias` | **8/8 PASS** (`core-0.1.0`) | `194.54 FPS` (`2.20 / 5.14 ms`) | Exact `rgba8`, `bcn_mask=0x7f` (no `tex.rt_linger` rounding failure even on `0.1.0`) |
| **Samsung Galaxy S24 FE (`SM-S731B`)** | `s5e9945` | Xclipse 940, SPAL `0x6403003` (ID 21) + Mesa RADV `27.0` | `XclipseRadv` / `ShadowBufferPool` (SPAL) or `PlacedMap` (RADV) | **9/9 PASS** (`core-0.1.2`, SPAL Std & SimMali) | `286.90 FPS` (`0.1.0` SPAL); `254.20 FPS` (`0.1.2` SPAL) | Proved hybrid `bcn_mask=0x07`; clean *Batman: Arkham Asylum* on both drivers |
| **TECNO `LJ9`** | `MT6897` | Mali-G615 MC6, ARM `0xb001000` (ID 9) | `MaliStock` / `ShadowBufferPool` | **9/9 PASS-FALLBACK** (`core-0.1.1`, 2 runs) | `61.50 FPS` (`0.1.0`); `57.62 FPS` (`0.1.1`) | Real ARM Mali driver passed all software BCn and shadow-pool probes |
| **Xiaomi `2511FPC34I`** | `MT6899` | Mali-G720 MC8, ARM `0xc401000` (ID 9) + `PanVK_faux123` (ID 20) | `MaliStock` / `ShadowBufferPool` | **9/9 PASS-FALLBACK** (`core-0.1.3`, Std & SimMali) | `105.93 FPS` (`2.51 / 9.44 ms`, `0.1.3`) | `0.00 MiB` leak delta; all three physical Mali devices pass `9/9` |
| **Poco X7 Pro (`2412DPC0AG`)** | `MT6899` | Mali-G720 MC7, ARM `0xc401000` (ID 9) | `MaliStock` / `ShadowBufferPool` | **9/9 PASS-FALLBACK** (`core-0.1.3`, Std & SimMali) | `185.66 FPS` (`1.53 / 5.39 ms`, `0.1.3`) | `0.00 MiB` leak delta; *EA Sports FC 27* `1,686` frames before `zero-shared` alias crash -> `6dcc61291` |
| **Google Pixel 10** | `Tensor G5` | PowerVR D-Series DXT-48-1536 MC1 (`0x6a5136`, ID 7, `Vulkan 1.4.344`) | `PowerVr` (`6dcc61291`; `GenericFallback` in `0.1.3`) / `ExportedAlias` | **9/9 PASS** (`core-0.1.3`, `8 PASS` + `1 PASS-FALLBACK`) | `175.31 FPS` (`3.03 / 5.70 ms`) | Hybrid `bcn_mask=0x1f` (BC1-BC5 HW, BC6H/BC7 SW), `samplerFilterMinmax=false`, `+0.02 MiB` leak |

## Wave-by-wave progression summary

| Wave / Tag | Commit Anchor | Scenario Count | Key Bugs Exposed in Field Testing | Hardening Applied |
|---|---|---|---|---|
| `core-0.1.0` | `1e1cff2d0` (`c18119d5a` APK) | 8 scenarios | UNORM8 clear 1-LSB rounding failures on Mali and QualcommStock (`tex.rgba_bcn`, `tex.rt_linger`); `fg.chain_smoke` SPAL warmup RSS spike (`3.84 to 4.16 MiB`); RADV 2s timeline probe timeout; Exynos `MemAvailable` exhaustion | Fixed UNORM `+/-1` LSB tolerance, `fg.chain_smoke` plateau vs slope check (`faf183a92`), per-format BCn probing without `textureCompressionBC` gate, `nvn_dirty` write-protect (`a3d17d017`, `8318df812`) |
| `core-0.1.1` | `da4841460` (`c98f95aad` APK) | 9 scenarios (`+hal.adaptive`) | `packer/romfs.py` `ModuleNotFoundError: No module named 'nsp_romfs'` on direct NSP/XCI shader splits (`01001F5010DFA000`); `CompanionDisplayController` lifecycle polish; build log sharing missing on Xclipse | Fixed `packer/romfs.py` import path (`fd7821951`); wired Adaptive-HAL `vka_texlimit` ceilings (`4d233194d`) and RADV blocking host-event skip (`b1a76da6d`) |
| `core-0.1.2` | `7042b69fe` (`b1a76da6d` APK) | 9 scenarios | Adreno 840 (`SM8850`) `mem.leak_10k` `+5.03 MiB` RSS with `0 B` placed leak; scaled depth copy without push descriptors (`format 126` on Mali); `MidRange` cache clamp firing too aggressively; embedded `.nup` add-on CPython fallback | Added RSS anon/file/shmem + `vkUnmapMemory` retention telemetry (`f5b0a0ec6`), descriptor-set `t2t_depth_draw` fallback (`f92bda213`), `< 1024 MiB` `MidRange` clamp (`46d188268`), Rust embedded `.nup` add-on shader split (`5309ec870`) |
| `core-0.1.3` | `46e03daf5` (`0.3.0-core.1.3`) | 9 scenarios | Google Pixel 10 (`PowerVR D-Series`, ID 7) classified under `GenericFallback` with `samplerFilterMinmax=false` & hybrid `bcn_mask=0x1f`; Poco X7 Pro (`Mali-G720 MC7`) hit `libGLES_mali.so+0x93e664` `SIGSEGV` immediately after `zero-shared image` alias creation (`EA Sports FC 27`); Odin 3 Track A bisect isolated `+442 MiB` idle `g_pcl` `.bin.parts` residency (`ef89eeda`) and `+24` `ub_flush()` pre-copy barriers/frame (`dbce66e8`); `vivo iPA2693` Adreno 840 isolated `file=+4.94 MiB` / `um_kept=79/79` in `mem.leak_10k` while `Xiaomi 2511FPC34I` (`Mali-G720 MC8`) reached `9/9 PASS-FALLBACK` | Added `PowerVr` HAL + `PN_QUIRK_NO_SAMPLER_MINMAX` + `PN_QUIRK_NO_IMAGE_ALIASING` (`6dcc61291`), elided untouched `ub_flush()` pre-copy barriers (`03020fd4d`), reclaimed idle `.bin.parts` residency + paced `pp_prepare()` (`0abcb2ebb`), and preferred `ExportedAlias` on `QualcommStock` (`8abfd7cde`) |

## Ledger chapter index

| Chapter | Scope |
|---|---|
| [timeline.md](timeline.md) | Chronological wave ledger (`core-0.1.0` to pre-`core-0.1.3`), root causes, and exact fix commits |
| [adreno.md](adreno.md) | Qualcomm Adreno (`SM7550` through `SM8850`) conformance, Turnip vs Stock driver findings, and Odin 3 / AYN Thor telemetry |
| [mali.md](mali.md) | ARM Mali (`Mali-G615 MC6`, `Mali-G720 MC7/MC8`) conformance, `ShadowBufferPool` parity, PanVK, and Simulated Mali comparison |
| [xclipse.md](xclipse.md) | Samsung Exynos 2400 / Xclipse 940 (`SM-S731B`) progression across Samsung SPAL and Mesa RADV |
| [playtests-and-builds.md](playtests-and-builds.md) | Real Switch title playtests, on-device build logs, failure forensics, and driver frame-pacing behavior |

The core validation suite and field-testing campaign were led by davdxpx.
