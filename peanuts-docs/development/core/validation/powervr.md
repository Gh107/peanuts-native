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
| `core-0.1.5+` (`c0368e3d2`) | Standard | **12/12 PASS** (`11 PASS`, `1 PASS-FALLBACK`) | `PowerVr`, `ExportedAlias`, `bcn_mask=0x1f`, native ASTC 4x4 | 124.26 FPS median (`cpu=4.19 ms`, `gpu=8.05 ms`, `0.30 MiB` delta, spread `0.14%`) | `tex.bcn_copy` `70.56 ms`, max diff `0/255`; baseline updated after `DM_VK_CHUNK_PASS=0` ABA proof (see below) |
| `core-0.1.5+` (`c0368e3d2`) | Simulated Mali | **12/12 PASS** (`2 PASS`, `10 PASS-FALLBACK`) | `PowerVr`, `ShadowBufferPool`, `DM_VK_BCN_ASTC=1` default | 122.89 FPS median (`cpu=4.24 ms`, `gpu=8.14 ms`, `0.14 MiB` delta, spread `3.85%`) | `tex.bcn_copy` fixed: `61.26 ms` (`7` checks, max diff `0/255`, `slow waits 1`, `0` ASTC demotions) after lazy single-variant ASTC pipeline init and `vka_tex_get_no_astc` on `copy_b2t`; baseline updated |
| `99ec44e3d` + L6 fixes | Standard (default `225152`, 3 repeats) | **18/18 PASS** | `PowerVr`, `ExportedAlias`, `bcn_mask=0x1f`, native ASTC 4x4 | 133.46 FPS median (`cpu=3.51 ms`, `gpu=7.493 ms`, `0.98 W`, `0.129 MiB` delta) | `pipe.bake_once` PASS (`bad_count=0.0`, `cold_miss=1.0`) |
| `99ec44e3d` + L6 fixes | Standard (`DM_VK_RG_RULES=225184`, L6 opt-in) | **18/18 PASS** | `PowerVr`, `ExportedAlias`, `bcn_mask=0x1f`, native ASTC 4x4 | 126.51 FPS (`cpu=3.824 ms`, `gpu=7.904 ms`, `1.009 W`) | `pipe.bake_once` PASS (`0 of 16384 blocks wrong`, `213.8 ms`) |

The `PowerVr` backend with `PN_QUIRK_NO_SAMPLER_MINMAX` and `PN_QUIRK_NO_IMAGE_ALIASING` came with `cded737fdc`. The
`core-0.1.5+` (`c0368e3d2`) runs replace the `core-0.1.4` baselines (`powervr`, `powervr-sim`).
Chunked passes are off by default on PowerVR since `1fa82f6a96`.

## `perf.soak` baseline delta (`159.74` to `124.26` FPS)

Both `core-0.1.4` and `core-0.1.5+` ran on the same Pixel 10 driver (`26.1@6967606`, Android 17). A direct ABA on Pixel 10
(`9e66a6610`) at steady `0.9` to `1.0 W` proved the FPS drop is caused solely by `DM_VK_CHUNK_PASS=0` (`1fa82f6a96`):

- `DM_VK_CHUNK_PASS=0` (PowerVR default): `127.9` to `129.5 FPS` (`cpu=4.12 / 3.78 ms`, `frame=7.82 / 7.72 ms`)
- `DM_VK_CHUNK_PASS=150` (`core-0.1.4` default): `180.9 FPS` (`cpu=3.32 ms`, `frame=5.53 ms`, `+41.4%`)

`perf.soak` runs a synchronous submit-and-wait loop over a single 1,000-draw pass on a `256x256` target, where chunking
overlaps GPU execution with CPU recording. Disabling mid-pass splits remains the right default for full-resolution TBDR
games, and CPU time (`4.45` to `3.98 to 4.19 ms`), power (`1.036` to `0.979 W`), and RSS delta (`6.11` to `0.12 to 0.30 MiB`)
all improved.

## Gameplay validation (`001c40c42` and `b6e615d9e`, Super Mario Odyssey)

- **Rendergraph default rules (`DM_VK_RG_RULES=12160` vs `94080` ABBA, `001c40c42`):** FPS rose from `37.84` to `39.56 to 39.81` (`+4.9%`, up from `29.91 FPS` at `8cdc30326`), p50/p95 improved from `27.84 / 34.58 ms` to `26.13 to 26.17 / 33.42 to 33.80 ms`, replay CPU dropped from `14.7` to `13.6 to 14.0 ms` (`-6.1%`), GPU p50 dropped from `18.5` to `17.5 to 18.0 ms` (`-4.1%`), passes dropped from `132.0` to `114.0 to 115.0` (`-13.3%`), barriers dropped from `95.0` to `85.5 to 86.0` (`-9.7%`), and attachments loaded/stored dropped from `78.83 / 64.77 MB/f` to `49.63 to 50.24 / 46.96 to 47.43 MB/f` (`-36.7%` / `-27.1%`). Power held near `2.35 to 3.08 W` with `0` `[RED]` lines.
- **GPU BCn to ASTC 4x4 (`DM_VK_FORCE_BCN_FALLBACK=1`, `DM_VK_BCN_ASTC=0` vs `1`):** on `001c40c42`, the lock-free histogram logged `ok=0 (vpool=0, saved 0.0 MiB), skip(fmt=244 flags=139)` (`flags: 0x4(plain)=139; fmt: 0x49=144 0x4c=93 0x4b=7`). After plain-pool `IMAGE` unlock (`b6e615d9e`) and pre-copy/RT ASTC demotion (`ab97f43d7`), SMO with forced `DM_VK_BCN_ASTC=1` transcoded `ok=139` (`144.8 MiB` saved, `0` `[RED]`, `0` demotions, `36.61 -> 36.60 FPS`, power `2.298 -> 2.125 W` or `-0.17 W`, `p99 41.14 -> 37.0 ms`).
- **`core-0.1.6` (`24ce8a91a1`, 2026-12-21) SMO `B3_CLEAR_ONLY` (`225152` vs `487296`) ABBA (125 s):** runs 2 to 4 completed cleanly (`35.98 -> 36.26 to 36.54 FPS`, `p95 33.49 -> 32.48 to 33.42 ms`, `p99 39.1 -> 36.85 to 37.46 ms`, replay `14.75 -> 14.675 ms`, GPU p50 `17.95 -> 17.95 ms`, passes/barriers `114/85.5 -> 114.25/85.25`, quiet begins `40.3 to 40.6` vs `40.3 to 40.7/f`, `0` new `[RED]`; run 2 logged a lower `2.084 W` vs `2.541/2.593/2.555 W` on runs 1/3/4). Run 5 (baseline `225152`) hit an intermittent `SIGBUS (BUS_ADRALN)` at `pc=0x1 lr=main+0x749060` in guest thread `0x1018 'InitSystem'` right after prewarm completed.
- **`core-0.1.6` (`24ce8a91a1`, 2026-12-21) *Metroid Dread* (`010093801237C000`, `DM_VK_BCN_ASTC=0` vs `1` AB, 160 s):** on-device build succeeded in `1m42s`; `0/0/0` faults, `42.55 -> 44.5 FPS` (`+4.6%`), `p95 35.01 -> 33.84 ms`, `p99 41.49 -> 39.69 ms`, replay `12.2 -> 11.7 ms`, GPU p50 `16.4 -> 16.0 ms`, `2.676 W` (`62.89 mW/f`), `0` `[RED]`, spotless visually. `BCn->ASTC` logged `ok=0, skip(fmt=2) fmt: 0x50=2` (BC1 to BC5 handled natively via `bcn_mask=0x1f`).
- **(`99ec44e3d` + L6 fixes, 2026-12-28) SMO `L6_OVERWRITE` proof-health (`DM_VK_RG_RULES=225184`, `DM_VK_RG_SHADOW=1`, Cascade Kingdom):** at `2,000` submissions, `15,625` L6 candidate passes (`16,316` colour slots), `3` proved, `960` `dont_care`, `704` completed (`690` measured, `14` rechecked), `0` unavailable, `0` `stale_gen`, and **`65` refused**. Diagnostic refusal capture confirmed `fbl=0` and PowerVR's `VK_QUERY_CONTROL_PRECISE_BIT` occlusion queries returned **`samples = 0`** with `available = 1` (`0/16384`, `0/22400`, `0/5600`, `0/1400`) on fullscreen draws. `OverwriteProofs` safely refused `65/68` signatures with zero visual corruption. Keep `PN_RG_RULE_L6_OVERWRITE` opt-in (and HAL-gate off on PowerVR before any future default promotion).

## Tester reports

| Date | Game | Device | Driver | Build | Symptom | Finding | Status | Evidence |
|---|---|---|---|---|---|---|---|---|
| `core-0.1.3` wave | conformance, Standard | Google Pixel 10 (`Tensor G5`, PowerVR DXT-48-1536 MC1) | system (`0x6a5136`) | `core-0.1.3` | none | 9/9 under the generic backend; no `samplerFilterMinmax`, BCn mask `0x1f` | fixed in `cded737fdc` (`PowerVr` backend) | the `core-0.1.4` runs |
| 2026-12-15 | conformance, Standard and simulated Mali | Google Pixel 10 (`Tensor G5`, PowerVR DXT-48-1536 MC1) | system (`0x6a5136`) | `core-0.1.4` | none | 9/9 in both modes on the `PowerVr` backend | nothing to fix | `tests/testlab/certified.tsv` |
| 2026-12-21 | conformance, Standard and simulated Mali + SMO ABBA | Google Pixel 10 (`Tensor G5`, PowerVR DXT-48-1536 MC1) | system (`26.1@6967606`, `0x6a5136`) | `core-0.1.5+` (`001c40c42`) | `tex.bcn_copy` fails 3/3 in SimMali (`submission did not finish`) | `DM_VK_BCN_ASTC=1` triggered synchronous compile of both ASTC compute variants and unnecessary first-use ASTC creation on `copy_b2t`, blowing past the 2.0 s wait timeout | fixed in `c0368e3d2` (lazy single-variant compile + `vka_tex_get_no_astc` on `copy_b2t`) | `powervr-001c40c42-20261221-145839.json`, `powervr-sim-001c40c42-20261221-150217.json` |
| 2026-12-21 | conformance, Standard and simulated Mali + SMO AB | Google Pixel 10 (`Tensor G5`, PowerVR DXT-48-1536 MC1) | system (`26.1@6967606`, `0x6a5136`) | `core-0.1.5+` (`c0368e3d2`) | none | 12/12 PASS in both Standard (`124.26 FPS`) and SimMali (`122.89 FPS`, `tex.bcn_copy` `61.26 ms`, diff `0/255`). SMO `b6e615d9e`+ `DM_VK_BCN_ASTC=1`: `ok=139`, `144.8 MiB` saved, `-0.17 W`, `0` `[RED]` | baselines updated | `tests/conformance/baselines/powervr.json`, `tests/conformance/baselines/powervr-sim.json` |
| 2026-12-21 | SMO `B3_CLEAR_ONLY` ABBA and *Metroid Dread* (`010093801237C000`) AB | Google Pixel 10 (`Tensor G5`, PowerVR DXT-48-1536 MC1) | system (`26.1@6967606`, `0x6a5136`) | `core-0.1.6` (`24ce8a91a1`) | SMO run 5 baseline intermittent `SIGBUS (BUS_ADRALN)` at `pc=0x1 lr=main+0x749060` in `InitSystem` | SMO runs 2 to 4 flat (`35.98 -> 36.26 to 36.54 FPS`, quiet begins `40.3 to 40.6` vs `40.3 to 40.7/f`). *Metroid Dread* built in `1m42s` and ran cleanly (`42.55 -> 44.5 FPS`, `p95 35.01 -> 33.84 ms`, `0` `[RED]`, `BCn->ASTC ok=0, skip(fmt=2) fmt: 0x50=2`) | recorded; monitor intermittent `InitSystem` `SIGBUS` | none |
| 2026-12-28 | conformance (`18/18` incl. `pipe.bake_once`) + SMO `L6_OVERWRITE` proof-health | Google Pixel 10 (`Tensor G5`, PowerVR DXT-48-1536 MC1) | system (`26.1@6967606`, `0x6a5136`, Vulkan `1.4.344`) | `99ec44e3d` + L6 fixes | L6 proofs refused (`65/68`, `dont_care` collapsed to `0`) | 18/18 PASS with default `225152` (`133.46 FPS`) and L6 `225184` (`126.51 FPS`); `pipe.bake_once` `0 of 16384 blocks wrong`. In SMO (`SHADOW=1`), `fbl=0`, `unavailable=0`, `stale_gen=0`, and PowerVR returned `samples=0` (`0/16384`, `0/22400`, `0/5600`, `0/1400`) on precise occlusion queries for fullscreen draws | keep `L6_OVERWRITE` opt-in; HAL-gate off on PowerVR before any future default promotion | none |
