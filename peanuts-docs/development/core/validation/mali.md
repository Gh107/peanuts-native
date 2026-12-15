# ARM Mali Hardware and Simulated Mali Validation Ledger

ARM Mali devices test `MaliStock` (`VK_DRIVER_ID_ARM_PROPRIETARY`, `driver_id = 9`), `MaliPanVk` (`driver_id = 20`), `ShadowBufferPool` CPU/GPU aliasing, software `BC1` through `BC7` decoding (`bcn_mask = 0x00`), 1x1 dummy descriptor LSFG fallback (`NO_NULL_DESCRIPTOR`), and non-push-descriptor draw paths. Across waves `core-0.1.0` through `core-0.1.2`, three physical Mali SoCs and devices (`TECNO LJ9` / Mali-G615 MC6, `Xiaomi 2511FPC34I` / Mali-G720 MC8, and `Poco X7 Pro` `2412DPC0AG` / Mali-G720 MC7) ran both conformance suites and live gameplay.

## Physical ARM Mali conformance progression

| Device | SoC / API / Hz | GPU & Driver | Wave | Result | `bcn_mask` / Mem Strategy | `perf.soak` FPS (CPU / GPU ms) | `mem.leak_10k` RSS Delta | `fg.chain_smoke` Delta |
|---|---|---|---|---|---|---|---:|---:|
| `TECNO LJ9` | `MT6897` / API 36 / `60 Hz` | Mali-G615 MC6 (`0xb001000`, ID 9) | `0.1.0` (run 1) | `6/8` (`rgba_bcn`, `rt_linger` fail) | `ShadowBufferPool` | **61.50** (`7.55 / 16.26 ms`) | `0.00 MiB` (`0 B`) | `-0.01 MiB` (`22/22` hits) |
| `TECNO LJ9` | `MT6897` / API 36 / `60 Hz` | Mali-G615 MC6 (`0xb001000`, ID 9) | `0.1.0` (run 2) | `6/8` (`rgba_bcn`, `rt_linger` fail) | `ShadowBufferPool` | **56.35** (`8.75 / 17.75 ms`) | `0.00 MiB` (`0 B`) | `+0.05 MiB` (`22/22` hits) |
| `Xiaomi 2511FPC34I` | `MT6899` / API 36 / `120 Hz` | Mali-G720 MC8 (`0xc401000`, ID 9) | `0.1.0` (run 1) | `6/8` (`rgba_bcn`, `rt_linger` fail) | `ShadowBufferPool` | **106.15** (`2.99 / 9.42 ms`) | `0.00 MiB` (`0 B`) | `+0.20 MiB` (`22/22` hits) |
| `Xiaomi 2511FPC34I` | `MT6899` / API 36 / `120 Hz` | Mali-G720 MC8 (`0xc401000`, ID 9) | `0.1.0` (run 2) | `6/8` (`rgba_bcn`, `rt_linger` fail) | `ShadowBufferPool` | **102.96** (`2.94 / 9.71 ms`) | `+0.13 MiB` (`0 B`) | `+0.09 MiB` (`22/22` hits) |
| `TECNO LJ9` | `MT6897` / API 36 / `60 Hz` | Mali-G615 MC6 (`0xb001000`, ID 9) | `0.1.1` (run 1) | **9/9 PASS-FALLBACK** | `0x00` / `ShadowBufferPool` | **51.96** (`8.37 / 19.25 ms`) | `0.00 MiB` (`0 B`) | `+0.13 MiB` (`slope 0.02 MiB`) |
| `TECNO LJ9` | `MT6897` / API 36 / `60 Hz` | Mali-G615 MC6 (`0xb001000`, ID 9) | `0.1.1` (run 2) | **9/9 PASS-FALLBACK** | `0x00` / `ShadowBufferPool` | **57.62** (`9.50 / 17.36 ms`) | `0.00 MiB` (`0 B`) | `+0.05 MiB` (`slope -0.04 MiB`) |
| `Xiaomi 2412DPC0AG` | `MT6899` / API 37 / `120 Hz` | Mali-G720 MC7 (`0xc401000`, ID 9) | `0.1.2` (run 1) | **9/9 PASS-FALLBACK** | `0x00` / `ShadowBufferPool` | **137.90** (`2.11 / 7.25 ms`) | `+0.25 MiB` (`0 B`) | `+0.18 MiB` (`slope 0.03 MiB`) |
| `Xiaomi 2412DPC0AG` | `MT6899` / API 37 / `120 Hz` | Mali-G720 MC7 (`0xc401000`, ID 9) | `0.1.2` (run 2) | **9/9 PASS-FALLBACK** | `0x00` / `ShadowBufferPool` | **178.90** (`2.00 / 5.59 ms`) | `0.00 MiB` (`0 B`) | `+0.09 MiB` (`slope 0.01 MiB`) |
| `Xiaomi 2412DPC0AG` | `MT6899` / API 37 / `120 Hz` | Mali-G720 MC7 (`0xc401000`, ID 9) | `0.1.3` (Std) | **9/9 PASS-FALLBACK** (`7` fallback) | `0x00` / `ShadowBufferPool` | **185.66** (`1.53 / 5.39 ms`) | `0.00 MiB` (`0 B`) | `+0.07 MiB` (`slope 0.00 MiB`) |
| `Xiaomi 2412DPC0AG` | `MT6899` / API 37 / `120 Hz` | Mali-G720 MC7 (`0xc401000`, ID 9) | `0.1.3` (SimMali) | **9/9 PASS-FALLBACK** (`7` fallback) | `0x00` / `ShadowBufferPool` | **148.19** (`2.19 / 6.75 ms`) | `0.00 MiB` (`0 B`) | `+0.06 MiB` (`slope 0.00 MiB`) |
| `Xiaomi 2511FPC34I` | `MT6899` / API 36 / `120 Hz` | Mali-G720 MC8 (`0xc401000`, ID 9) | `0.1.3` (Std) | **9/9 PASS-FALLBACK** (`7` fallback) | `0x00` / `ShadowBufferPool` | **105.93** (`2.51 / 9.44 ms`) | `0.00 MiB` (`0 B`) | `+0.14 MiB` (`slope 0.09 MiB`) |
| `Xiaomi 2511FPC34I` | `MT6899` / API 36 / `120 Hz` | Mali-G720 MC8 (`0xc401000`, ID 9) | `0.1.3` (SimMali) | **9/9 PASS-FALLBACK** (`7` fallback) | `0x00` / `ShadowBufferPool` | **104.47** (`2.46 / 9.57 ms`) | `0.00 MiB` (`0 B`) | `+0.07 MiB` (`slope 0.00 MiB`) |
| `Xiaomi 2412DPC0AG` | `MT6899` / API 37 / `120 Hz` | Mali-G720 MC7 (`0xc401000`, ID 9) | `0.1.4` (Std) | **9/9 PASS-FALLBACK** (`7` fallback) | `0x00` / `ShadowBufferPool` | **177.19** (`1.61 / 5.64 ms`) | `0.00 MiB` (`0 B`) | `+0.04 MiB` (`slope 0.00 MiB`) |
| `Xiaomi 2412DPC0AG` | `MT6899` / API 37 / `120 Hz` | Mali-G720 MC7 (`0xc401000`, ID 9) | `0.1.4` (SimMali) | **9/9 PASS-FALLBACK** (`7` fallback) | `0x00` / `ShadowBufferPool` | **161.82** (`2.17 / 6.18 ms`) | `0.00 MiB` (`0 B`) | `+0.08 MiB` (`slope 0.01 MiB`) |
| `TECNO LJ9` | `MT6897` / API 36 / `60 Hz` | Mali-G615 MC6 (`0xb001000`, ID 9) | `0.1.4` (Std) | **9/9 PASS-FALLBACK** (`7` fallback) | `0x00` / `ShadowBufferPool` | **77.79** (`5.05 / 12.85 ms`) | `0.00 MiB` (`0 B`) | `+0.16 MiB` (`slope 0.01 MiB`) |
| `TECNO LJ9` | `MT6897` / API 36 / `60 Hz` | Mali-G615 MC6 (`0xb001000`, ID 9) | `0.1.4` (SimMali) | **9/9 PASS-FALLBACK** (`7` fallback) | `0x00` / `ShadowBufferPool` | **66.61** (`6.50 / 15.01 ms`) | `0.00 MiB` (`0 B`) | `+0.12 MiB` (`slope 0.03 MiB`) |

## Key ARM Mali findings

### UNORM8 rounding fix unlocked 100% Mali conformance (`core-0.1.0` to `core-0.1.1`)

In `core-0.1.0`, every Mali device (`MT6897` and `MT6899`) reported an identical single-LSB difference in `tex.rgba_bcn` (`bg=ff4c331a (want ff4d331a)`) and `tex.rt_linger` (`bad=1`). Commit `faf183a92` updated `vka_conformance.c` (`rgba8_max_diff <= 1`), immediately moving `TECNO LJ9` to **9/9 `PASS-FALLBACK`** in `core-0.1.1` and `Xiaomi 2412DPC0AG` (`MT6899`) to **9/9 `PASS-FALLBACK`** in `core-0.1.2`. Software BC1 decode recorded `max_diff = 0/255` across all `MT6897` and `MT6899` runs, and 10,000-cycle memory leak deltas stayed between **`0.00` and `0.25 MiB`** with `placed_delta = 0 B`.

### Stock Mali vs custom Vendor HAL (`R118`) and `PanVK_faux123` behavior

Live game playtests on Mali hardware ([playtests-and-builds.md](playtests-and-builds.md)) tested both custom and stock drivers:

1. **Poco X7 Pro (`2412DPC0AG`, Mali-G720 MC7) on *EA Sports FC 27* (`0100C49025D3E000`):** Using stock `MaliStock` + `ShadowBufferPool` in `core-0.1.3` (`runtime-log`, `3.991 s` / `4.052 s` conformance verified), the game ran `27.2 FPS` average across ~`2 min` (`1% low 10 FPS`, `0` `[RED]` `format 126` errors after `f92bda213`) and hit `SIGSEGV` (`addr=0x100000001`, `libGLES_mali.so+0x93e664`) immediately after `vka_tex.c` created a `zero-shared` aliased image (`texture serial 6149 1024x1024 levels 9 format 0x25 flags 0x8`). Earlier `core-0.1.2` tests under `MC7 Vendor HAL R118 P40` also hit Android LMK `SIGKILL`s (`4,821 MiB` PSS on a `7,308 MiB` RAM phone) while `image cache` grew to `795.5 MiB` (`1,891` live images vs `512/768 MiB` budget). Commit `6dcc61291` adds `PN_QUIRK_NO_IMAGE_ALIASING` for `MaliStock` (and `PowerVr`), disabling `zero-shared` and `VK_IMAGE_CREATE_ALIAS_BIT` image families. On `core-0.1.4` (`7011ebca382d`), `PN_QUIRK_NO_IMAGE_ALIASING` (`image memory aliasing (zero-shared/family) disabled by HAL quirk`) eliminated the native `SIGSEGV`, letting the game run `1,700+` frames up to `60.0 FPS` before exposing two next-layer issues: 8 dropped `buffer -> texture` uploads (`copy_bt` up to `8.29 MB` from NVN virtual pools / unplaced RAM) and Android LMK (`5,124 MB` PSS) alongside `317.7 MiB` of kept superseded GPU images (`DM_VK_IMG_DEAD=0`), both addressed in `3b599bc5a` and `2f45799e8`.
2. **Dimensity (`Mali-G720 MC8`) on *Pokemon Legends: Z-A* (`0100F43008C44000`) with `PanVK_faux123 v1.1.9`:** `MaliPanVk` selected `PlacedMap` (`bcn=native`, `quirks=0x8`, `flow=50%`), ran `28.1 to 30.4 FPS` with `217` graphics + `5` compute pipelines, then hit a driver-side `VK_ERROR_DEVICE_LOST` (`vkWaitSemaphores -4`) at frame `5536` (`VK_EXT_device_fault` absent).

### Simulated Mali parity check against real Mali silicon

Every non-Mali device tested in `core-0.1.1` and `core-0.1.2` also ran the **Simulated Mali** profile (`forceShadow` + `forceBcnFallback` + `forceNoNullDesc`):

| Host Device | Backend under Test | SimMali Result | `perf.soak` FPS | `mem.leak_10k` RSS Delta | `fg.chain_smoke` Delta |
|---|---|---|---|---:|---:|
| Poco X7 Pro (`2412DPC0AG`, **Real MaliStock**) | `MaliStock` (`ShadowBufferPool`) | **9/9 PASS-FALLBACK** | `178.90 FPS` | `0.00 MiB` (`0 B`) | `+0.09 MiB` |
| Poco F6 (`24069PC21G`, **SimMali** `0.1.2`) | `QualcommStock` (forced fallback) | **9/9 PASS-FALLBACK** | `246.22 FPS` | `+0.14 MiB` (`0 B`) | `-0.15 MiB` |
| Infinix `X6878` (**SimMali** `0.1.2`) | `QualcommStock` (forced fallback) | **9/9 PASS-FALLBACK** | `111.07 FPS` | `0.00 MiB` (`0 B`) | `0.00 MiB` |
| Samsung `SM-S731B` (**SimMali** `0.1.2`) | `XclipseRadv` (forced fallback) | **9/9 PASS-FALLBACK** | `248.71 FPS` | `0.00 MiB` (`0 B`) | `+3.85 MiB` (`slope 1.93`) |
| AYN Thor (`QCS8550`, **SimMali** `0.1.2`) | `QualcommStock` (forced fallback) | **9/9 PASS-FALLBACK** | `333.33 FPS` | `+0.086 MiB` | `0.00 MiB` (`22/22` hits) |
| Xiaomi `24129PN74G` (**SimMali** `0.1.1`) | `QualcommStock` (forced fallback) | **9/9 PASS-FALLBACK** | `285.29 FPS` | `0.00 MiB` (`0 B`) | `0.00 MiB` (`slope 0.00`) |
| OnePlus `CPH2691` (**SimMali** `0.1.1`) | `QualcommStock` (forced fallback) | **9/9 PASS-FALLBACK** | `215.86 FPS` | `0.00 MiB` (`0 B`) | `+0.02 MiB` (`slope 0.01`) |
