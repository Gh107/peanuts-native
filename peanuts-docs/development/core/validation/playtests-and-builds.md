# Real-Title Playtests and On-Device Build Logs

Alongside synthetic Conformance APK verification, testers submitted **17 gameplay/diagnostic logs**, **5 full on-device build bundles**, and **1 structured gameplay run report** across seven Switch titles and three GPU architectures.

## Title-by-title gameplay and build matrix

| Title ID & Game | Test Hardware & Driver | Wave | Build Pipeline Summary | Gameplay Performance & Key Observations |
|---|---|---|---|---|
| `0100E870163CA000` *Batman: Arkham Asylum* (`v0`) | Samsung `SM-S731B` (`s5e9945`, Xclipse 940), SPAL & Mesa RADV `27.0` | `0.1.0` -> `0.1.2` | `0.1.1` build (`01599e8f.zip`): Rust `rewritePack` rewrote `main` + `sdk` in **`5351 ms` (`5.4 s`)** vs **`42.4 s`** Python baseline (`0.2.1-rc2`); `41,809` shaders split across `575` of `2,822` RomFS files (`212.7 MiB` pack) | RADV `0.1.2` (`d7f2c9c8.log`): `0` `[RED]` errors, `PlacedMap`, `bcn=0x7f`, `25.6 to 59.7 FPS`. SPAL `0.1.2` (`71a72420.log`): `0` `[RED]` errors, `ShadowBufferPool`, hybrid `bcn=0x7`, `27.0 to 60.0 FPS`, `32 FPS` gameplay screenshot (`2.9 W`, `0.8 GB` game RAM, clean floor textures) |
| `01007EF00011E000` *The Legend of Zelda: Breath of the Wild* (`v1114112`, `2` DLCs) | Samsung `SM-S948B` (`SM8850`, Adreno 840, API 37), `Turnip T30` (`1080p` docked, `60 FPS` cap, LSFG off) | `0.1.2` | `1fe63ecc.zip`: Rust `rewritePack` rewrote `3` modules in **`2413 ms` (`2.4 s`)**; `978` of `48,157` RomFS files scanned, `19,592` shaders translated, `201.7 MiB` pack; hit `[rust-pack] fallback: extra add-ons require CPython shader_split.py` (resolved in `5309ec870`) | `480 s` run report (`c118dd46.json`): **`59.86 FPS` average**, **`49.38 FPS` 1% low**, `5` stutters, **`5.68 W` average**, `0.62 Wh`, `60.2 FPS` max, `PlacedMap`, `bcn=0x7f`, `tier=2`, `6` `[RED]` buffer bounds warnings only |
| `01005EA01C0FC000` *Sonic x Shadow Generations* (`v131072` / `v1.10`, `4` of `5` DLCs) | Poco F6 (`24069PC21G`, `SM8635`, Adreno 735, API 34), Turnip `2648b2059f` & Stock Vulkan `1.3.128` (`512.762.18`) | `0.1.2` | `88b14dca.zip`: Total build **`165 s`** (`19 GB` import at `501.0 MB/s` + `6,201` shaders -> `263.4 MiB` pack); Rust `rewritePack` rewrote `3` modules (`main`, `subsdk0`, `sdk`) in **`5009 ms` (`5.0 s`)**; `4` embedded `.nup` DLCs triggered CPython `shader-split` fallback (fixed in `5309ec870`) | **Turnip `2648b2059f`** (`15 min`, `7b47d1b7.zip` + screenshot): started ~`60 FPS` (`33` prewarm keys in `0.0 s`), settled at `30 to 35 FPS` (`1% low 17`, `28.5 ms` frame / `20.4 ms` GPU, `5.1 W`, `76 C` SoC, `47 C` battery, `2.1 GB` game RAM) under CPU thermal throttle (`1401 / 1324 MHz`); brief Shadow skin glitch self-resolved. **Stock `1.3.128`** (`88a54fc8.txt`): `59.9 to 60.0 FPS` menus, `35.5 to 44.2 FPS` gameplay; `DM_VK_PREWARM=0` auto-disabled (`< 512.800`) left `285` keys un-prewarmed while `throttle red` capped CPU to `1708 / 1766 MHz` |
| `0100C49025D3E000` *EA Sports FC 27* (`v655360`) | Poco X7 Pro (`2412DPC0AG`, `MT6899`, Mali-G720 MC7), Vendor HAL `R118` & Stock `MaliStock` | `0.1.2` -> `0.1.3` | Standard `0.1.2` / `0.1.3` test builds | `0.1.2` exposed non-push-descriptor `t2t_depth_draw` (`format 126`, fixed in `f92bda213`). `0.1.3` Stock `MaliStock` + `ShadowBufferPool` ran `27.2 FPS` (`2m`, `0` `[RED]` format errors) before `libGLES_mali.so+0x93e664` `SIGSEGV` right after `zero-shared image` serial `6149`; `PN_QUIRK_NO_IMAGE_ALIASING` (`6dcc61291`) disables `zero-shared` and image-family aliasing on `MaliStock` |
| `0100F43008C44000` *Pokemon Legends: Z-A* (`v393216`) | Dimensity (`Mali-G720 MC8`), `PanVK_faux123 v1.1.9` (`Mesa 26.3.0-devel`, ID 20) | `0.1.0` | Pre-built test pack | `MaliPanVk` + `PlacedMap` + native `bcn` (`quirks=0x8`, `flow=50%`); `28.1 to 30.4 FPS` across `217` gfx + `5` compute pipelines (`221` prewarm keys); stopped on PanVK driver `VK_ERROR_DEVICE_LOST` (`vkWaitSemaphores -4`) at frame `5536` (`b8d82796.log`) |
| `01001F5010DFA000` *Pokemon Legends: Arceus* (`v262144`) | Infinix `X6878` (`SM7635`, direct NSP/XCI dump) | `0.1.1` | `c620ea06.zip`: Direct dump build failed in `split` (`1 s`) after `[rust-pack] fallback: split input is null` dropped into `packer/romfs.py:117` | `ModuleNotFoundError: No module named 'nsp_romfs'` confirmed `romfs.py` path resolution bug; fixed in `fd7821951` |
| `0100000000010000` *Super Mario Odyssey* | AYN Thor (`QCS8550`) & Odin 3 (`SM8750`) | `0.1.0`..`0.1.3` | Automated `device_smoke.py` runs | Thor `PN_GPU_FLOOR_BEAT=0`: `2.58 to 2.71 W` vs `3.65 W` at `59.8 FPS`; Odin 3 Cascade Kingdom ABBA (`PR #14`, `393e89f82`): flat vs `v0.2.1-1`, highlighting earlier `v0.1.5 -> v0.2.1` `+456 MiB` RSS and `+29` barrier regression |

## Forensics of key build and runtime findings

### Rust rewriter speedup vs embedded-`.nup` add-on CPython fallback

On-device build bundles across Samsung Exynos (`SM-S731B`), Xiaomi Poco F6 (`24069PC21G`), and Samsung `SM-S948B` confirmed substantial real-phone speedup once Rust `rewritePack` took over NSO module rewriting:

1. *Batman: Arkham Asylum* (`2` modules): **`42.4 s`** Python (`0.2.1-rc2`, `main 29.8 s + sdk 12.6 s`) dropped to **`5.35 s`** in Rust (`5351 ms`, **`7.9x`** faster on-device).
2. *The Legend of Zelda: Breath of the Wild* (`3` modules): **`2.41 s`** (`2413 ms`).
3. *Sonic x Shadow Generations* (`3` modules): **`5.01 s`** (`5009 ms`).

Both *Breath of the Wild* (`2` DLCs) and *Sonic x Shadow Generations* (`4` DLCs) still dropped `shader-split` back to CPython in `core-0.1.2` with `[rust-pack] fallback: extra add-ons require CPython shader_split.py`. Commit `5309ec870` (hardened in `crates/android-pack-jni` and `crates/shader-split`) scans embedded `.nup` add-on `RomFS` trees under `/aoc/<idx>` directly in Rust and fails closed only on Zstd-compressed NUP payloads.

### Non-aligned virtual pool and `DM_VK_PREWARM=0` behavior in *Sonic x Shadow Generations*

Both the Turnip (`9,463` lines, `2,237` `[RED]` lines) and Stock Qualcomm (`3,799` lines, `964` `[RED]` lines) runs on `01005EA01C0FC000` share two game/NVN behaviors unrelated to HAL selection:

1. Repeated `[RED] virtual pool ... request 0x1+0x10000 (physical offset 0) is not 4 KB aligned` and `indirect draws: outside vertex shaders` diagnostic lines emitted by NVN pool sub-allocations on Android `ExportedAlias` / `PlacedMap`.
2. Thermal CPU scaling (`throttle red`) on Poco F6 reducing prime/big cluster caps from `3014 MHz` down to `1324 MHz` (Turnip, `15 min`, `76 C` SoC) and `1766 MHz` (Stock), shifting the bottleneck onto GPU/CPU frame times (`28.5 ms`).
3. On Stock Qualcomm Vulkan `1.3.128` (`512.762.18`), Peanuts automatically disabled background shader prewarm (`DM_VK_PREWARM=0 because driver_id=8 ... driver version before 512.800`) to avoid buggy older Qualcomm driver multi-thread PSO compiles, deferring `285` saved pipeline keys to runtime async builds (`231` compiled during play).
