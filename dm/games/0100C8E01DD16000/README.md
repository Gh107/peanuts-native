# Europa (`0100C8E01DD16000`)

<!-- PEANUTS: Peanuts-only profile (Banana Native has none for this title) -->

*Europa* (Unreal Engine 4.26 / 4.27: `FMallocBinned3`; SDK `17.5.3`, NVN). `subsdk0` is the movie module. `main` imports `nn::ro`, but the RomFS has no NRO.

## Status

Provisional (2026-11-30). Packed on the PC from update 1.4.0: all three modules rewritten, all 11,537 shaders translated and valid for `spirv-val`.

Played on an AYN Thor (Adreno 740, Turnip 27.0.0-R2), 2026-11-30: title, New Game, the intro and the first canyon in play (walking, the camera, jumping) at 59.3 fps (frame time p50 16.8 ms, p95 21.7 ms, GPU 9-10 ms); footprint peak 3.6 GB; audio at 48 kHz with 2 underruns at the start only; the save persists (Continue resumes it after a relaunch); no crash in 4 runs. A relaunch reads the pipeline cache and starts without a prepare. The profile offers frame rate caps from 20 to 120 fps (see [Frame rate](#frame-rate)). On the release list from 0.1.10 (`release/release-titles.txt`, so in the default APK), with no readiness row. <!-- PEANUTS: on the 0.1.10 release list -->

**Background pipelines off** (`recommend any pso_async=off` in `game.tsv`): on a first run with them on, the draws skipped while their pipelines were made left the lighting bright green and white for the whole level, from the intro's island scene on; every later run (pipelines cached) drew it right, and a cold run with `DM_VK_PSO_ASYNC=0` drew it right from the start, at the cost of first-run stalls of up to 3.4 s. Most likely a one-time capture (sky light or reflection capture) drawn while its pipelines were missing; not confirmed.

## Frame rate

Unreal steps the game by the time that passed, so a cap changes the frame rate but not the game speed. The game's config holds 30 fps with `rhi.SyncInterval 2`. The profile offers caps from 20 to 120 fps, 60 by default, 90 and 120 experimental: `fps_target 60` writes `rhi.SyncInterval 1` by name, and on 1.4.0 the FPSLocker Warehouse rows set `t.MaxFPS` to the cap and turn `r.VSync` off (both addresses checked against this `main`).

Measured on the AYN Thor (Snapdragon 8 Gen 2), Android 13, Turnip 27.0.0-R2, 2026-11-30, from Continue through the intro cinematic to a short walk at the gravestone. Rendered fps: 19.8 at 20, 29.9 at 30, 39.5 at 40, 44.9 at 45, 59.3 at 60, 87-90 at 90, 89-119 at 120. Game speed held at every cap: the cinematic took the same time (within the 3-4 s of the check) and the walk ended at the same spot. The panel ran at 118.5 to 120 Hz, so 90 and 120 were shown.

## Builds

| Version | Display | `main` | `subsdk0` | `sdk` |
|---|---|---|---|---|
| `v262144` | `1.4.0` | `3f2e96a4396944a1c60d83e9127e4b6e` | `2f9e7f4ec017bb00e214af7c2fd70f4b` | `311deab1f062b504f3d646a49ddcd4e8` |

The base game (`v0`) is not listed: the update is the package build.

## Shaders

The RomFS is one Unreal pak, `EuropaSwitch/Content/Paks/EuropaSwitch-Switch.pak` (2.2 GB), with Oodle-compressed entries and no shader code archives: the shaders are inline in the cooked packages and in `Engine/GlobalShaderCache-SF_GLSL_SWITCH.bin` (1,644 of them), as DRAGON BALL Z: KAKAROT's. 11,537 stage shaders: 2,928 vertex, 7,814 pixel, 792 compute, 3 geometry; all in the `other` group, as Kakarot's (`shader_groups` names shader code archives, which this pak has none of). The split needs the Oodle streams decoded: without a decoder it reads none (`[RED] … Oodle- or LZ5-compressed game files`, `shaders: 0`); with the ooz worker (`DM_OODLE_OOZ`, `dm/third_party/ooz`) it reads them all. The vertex shaders are paired with a cover pixel shader (2,928 variation pairs). The Vulkan library is 208.4 MB (703.0 MB of SPIR-V before compression).

No `pc_build.tsv` yet: a PC build of this game needs `DM_OODLE_OOZ` set by hand until one says `decode oodle` (the phone's Build uses the game's own decoder or the APK's ooz library).

## Rewrite census

From the `v262144` (`1.4.0`) survey:

- `main`: 16,469,010 instructions (1,650 undecodable), 63,643 `x18` uses, 5 `mrs tpidr_el0`. The rewriter found `FMallocBinned3` (Unreal Engine 4.26 / 4.27), the engine region reserved from `nninitStartup`, and the console variables `t.MaxFPS`, `rhi.SyncInterval`, `r.Streaming.PoolSize`.
- `sdk`: 1,547,469 instructions (275 undecodable), 13,386 `x18` uses, 122 `mrs tpidrro_el0`, 60 `svc`, 40 `mrs cntpct_el0`, 3 `msr tpidr_el0`.

## Memory

The survey's guess for Unreal: the NPDM declares 80 MB of system resource, and `nninitStartup` reserves a large address region for `FMallocBinned3`, so the 64 GB alias region of the Unreal bring-up (`mem_reserve 0x1028000000`, `mem_alias 0x1000000000`); the rewriter cuts the allocator and fits the region to the alias region (`dm/tools/ue_malloc.py`, `ue_region.py`), as Octopath Traveler 0. No `mem_used`: with a system resource the game sets no heap against the pool. On the AYN Thor the layout works as guessed: footprint peak 3.6 GB, no refused map.

## Open

- A first-run prewarm seed would let Background pipelines stay on (the green lighting comes from draws skipped while their pipelines are made).
- Game owned runs uncapped with display pacing (`present_interval display`) rather than at the game's own rate: here 75-88 fps instead of 30.
- Not tested: movies, play past the first canyon, Qualcomm's system driver, a 10-minute session.
- Companion: none.
