# Imagination PowerVR Validation Ledger

One PowerVR device has run the test builds so far: a Google Pixel 10 (`Tensor G5`, PowerVR D-Series DXT-48-1536 MC1,
driver ID 7, driver version `0x6a5136`, Vulkan 1.4.344). Its reports led to the `PowerVr` HAL backend.

## Conformance progression on the Google Pixel 10

| Wave | Mode | Result | HAL and memory | `perf.soak` | Finding |
|---|---|---|---|---|---|
| `core-0.1.3` | Standard | 9/9 PASS | `GenericFallback`, `ExportedAlias`; BCn mask `0x1f` (BC1 to BC5 on the GPU, BC6H and BC7 decoded) | 175.31 FPS, 0.02 MiB leak | the device fell back to the generic backend and has no `samplerFilterMinmax` |
| `core-0.1.4` | Standard | 9/9 PASS | `PowerVr`, `ExportedAlias`, `quirks=0x183a` | 159.74 FPS median, 0.00 MiB leak | the `PowerVr` backend on the device |
| `core-0.1.4` | Simulated Mali | 9/9 PASS | `PowerVr`, `ShadowBufferPool`, BCn decoded in software | 205.93 FPS | the simulated path on the device |
| `core-0.1.5+` (`001c40c42`) | Standard | 12/12 PASS (`11 PASS`, `1 PASS-FALLBACK`) | `PowerVr`, `ExportedAlias`, `bcn_mask=0x1f`, native ASTC 4x4 | 126.79 FPS median (`cpu=3.978 ms`, `gpu=7.887 ms`, `0.979 W`, `0.18 MiB` delta) | all 3 new scenarios (`tex.bcn_copy`, `gfx.clear.readback`, `hal.watchdog`) passed; `perf.soak` fps lower vs `159.74` baseline while CPU ms, watts, and RSS improved |
| `core-0.1.5+` (`001c40c42`) | Simulated Mali | 11/12 PASS (`1 NEW-FAIL`: `tex.bcn_copy` 3/3) | `PowerVr`, `ShadowBufferPool`, `DM_VK_BCN_ASTC=1` default | 127.62 FPS median (`cpu=3.91 ms`, spread `1.41%`) | `tex.bcn_copy` timed out (`submission did not finish`, `bcn_copy_max_diff=255`) with `bpb 8 (image 16)` on format `157`; passed 100% (`186.4 ms`, max diff `0/255`) with `DM_VK_BCN_ASTC=0` |

The `PowerVr` backend with `PN_QUIRK_NO_SAMPLER_MINMAX` and `PN_QUIRK_NO_IMAGE_ALIASING` came with `cded737fdc`. Both
`core-0.1.4` runs are the device's baselines in `tests/testlab/certified.tsv` (`powervr`, `powervr-sim`, `02140a3fbf`).
Chunked passes are off by default on PowerVR since `1fa82f6a96`.

## Gameplay validation (`001c40c42`, Super Mario Odyssey)

- **Rendergraph default rules (`DM_VK_RG_RULES=12160` vs `94080` ABBA):** FPS rose from `37.84` to `39.56 to 39.81` (`+4.9%`, up from `29.91 FPS` at `8cdc30326`), p50/p95 improved from `27.84 / 34.58 ms` to `26.13 to 26.17 / 33.42 to 33.80 ms`, replay CPU dropped from `14.7` to `13.6 to 14.0 ms` (`-6.1%`), GPU p50 dropped from `18.5` to `17.5 to 18.0 ms` (`-4.1%`), passes dropped from `132.0` to `114.0 to 115.0` (`-13.3%`), barriers dropped from `95.0` to `85.5 to 86.0` (`-9.7%`), and attachments loaded/stored dropped from `78.83 / 64.77 MB/f` to `49.63 to 50.24 / 46.96 to 47.43 MB/f` (`-36.7%` / `-27.1%`). Power held near `2.35 to 3.08 W` with `0` `[RED]` lines.
- **GPU BCn to ASTC 4x4 (`DM_VK_FORCE_BCN_FALLBACK=1`, `DM_VK_BCN_ASTC=0` vs `1`):** ran cleanly (`38.55` vs `39.06 FPS`, `0` `[RED]`, clean hardware screenshots). On `001c40c42`, the lock-free histogram logged `ok=0 (vpool=0, saved 0.0 MiB), skip(fmt=244 flags=139)` (`flags: 0x4(plain)=139; fmt: 0x49=144 0x4c=93 0x4b=7`). Plain-pool `IMAGE` unlock (`b6e615d9e`) and pre-copy/RT ASTC demotion (`ab97f43d7`) landed immediately after this capture and should be re-run on Pixel 10.

## Tester reports

| Date | Game | Device | Driver | Build | Symptom | Finding | Status | Evidence |
|---|---|---|---|---|---|---|---|---|
| `core-0.1.3` wave | conformance, Standard | Google Pixel 10 (`Tensor G5`, PowerVR DXT-48-1536 MC1) | system (`0x6a5136`) | `core-0.1.3` | none | 9/9 under the generic backend; no `samplerFilterMinmax`, BCn mask `0x1f` | fixed in `cded737fdc` (`PowerVr` backend) | the `core-0.1.4` runs |
| 2026-12-15 | conformance, Standard and simulated Mali | Google Pixel 10 (`Tensor G5`, PowerVR DXT-48-1536 MC1) | system (`0x6a5136`) | `core-0.1.4` | none | 9/9 in both modes on the `PowerVr` backend | nothing to fix | `tests/testlab/certified.tsv` |
| 2026-12-21 | conformance, Standard and simulated Mali + SMO ABBA | Google Pixel 10 (`Tensor G5`, PowerVR DXT-48-1536 MC1) | system (`26.1@6967606`, `0x6a5136`) | `core-0.1.5+` (`001c40c42`) | `tex.bcn_copy` fails 3/3 in SimMali (`submission did not finish`) | `DM_VK_BCN_ASTC=1` broke `b2t` mirror (`bpb 8 (image 16)` on format `157`); `DM_VK_BCN_ASTC=0` passed (`186.4 ms`, diff `0/255`). Standard 12/12 PASS. SMO `12160 -> 94080`: `37.84 -> 39.56 to 39.81 FPS`, `-36.7%` loaded / `-27.1%` stored | ASTC demote fix (`ab97f43d7`) and plain-pool unlock (`b6e615d9e`) landed after capture; re-run pending | `powervr-001c40c42-20261221-145839.json`, `powervr-sim-001c40c42-20261221-150217.json` |
