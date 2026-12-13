# Mega Man 11 (`0100B0C0086B0000`)

<!-- PEANUTS: Peanuts-only profile (Banana Native has none for this title) -->

Capcom's *Mega Man 11* (MT Framework, SDK `4.5.0`, NVN; NEX `4.3.1` online libraries).

## Status

Provisional (2026-11-30). Packed on the PC from update 1.0.1: both modules rewritten, all 28,128 shaders translated and valid for `spirv-val`.

Played on an AYN Thor (Adreno 740, Turnip 27.0.0-R2), 2026-11-30, about 7 minutes: the attract cutscene, the title, New Game, the difficulty select, the intro, Stage Select and Block Man's stage (walking, jumping, the buster, a death and the respawn). 59.3 fps throughout (frame time p50 16.9 ms, p95 18.5 ms in the stage, GPU 4.7 ms), footprint 3.1 GB, audio at 48 kHz with 3 underruns at the start only, no crash. A relaunch reads the pipeline cache and starts without a prepare. The profile offers Game owned and 60 only. On the release list from 0.1.10 (`release/release-titles.txt`, so in the default APK), with no readiness row. <!-- PEANUTS: on the 0.1.10 release list -->

## Frame rate

The game runs fixed frames: MT Framework's main loop sleeps to each 1/60 s and steps the game one frame each time, with no catch-up. A cap under 60 runs it slow and its own limiter holds 60, so the profile offers Game owned and 60 only (`fps_modes 60`). <!-- PEANUTS: Game owned and 60 only -->

Checked on the AYN Thor (Snapdragon 8 Gen 2), Android 13, Turnip 27.0.0-R2, 2026-11-30: with a 30 cap set by hand (`DM_FPS_LIMIT=30`) it rendered 29.9 fps and ran slow (the boot notice took 16-20 s instead of about 10 s, and a stretch of the attract cutscene 12 s instead of 8 s). Game owned: 59.3 fps.

## Builds

| Version | Display | `main` | `sdk` |
|---|---|---|---|
| `v65536` | `1.0.1` | `047fdd0c5af5f1c570d0d8f1b9e934b3` | `e01ad5381c948c4ec3b0bb210b08d5c8` |

The base game (`v0`) is not listed: the update is the package build.

## Shaders

28,128 MT Framework SPK shaders from the ARC archives under `nativeNXx64/` (`shader_split.py` `mtarc_members`, `mtspk_shaders`, the reader of The Great Ace Attorney Chronicles and Resident Evil 6): 14,064 vertex and 14,064 pixel. The package's own vertex / pixel combinations are not read, so the vertex shaders are paired with a cover of 3 pixel shaders (42,192 variation pairs in `shader_pairs.tsv`). The Vulkan library is 136.7 MB (450.6 MB of SPIR-V before compression).

## Rewrite census

From the `v65536` (`1.0.1`) survey:

- `main`: 2,128,653 instructions (11 undecodable), 3,816 `x18` uses, 10 `mrs tpidr_el0`.
- `sdk`: 1,063,440 instructions (12 undecodable), 6,907 `x18` uses, 57 `svc`, 54 `mrs tpidrro_el0`, 34 `mrs cntpct_el0`, 4 `msr tpidr_el0`, 2 `mrs tpidr_el0`.

## Memory

The survey's guess, the same as the other MT Framework games without virtual address memory: the NPDM declares no system resource and `main` sets a heap of the pool − 64 MB, so a 4 GB block (`mem_reserve 0x100000000`, `mem_alias 0x10000000`, `mem_stack 0x10000000`). This game's two rewritten modules are 34 MB (`main` 22.8 MB, `sdk` 11.4 MB) plus 10 MB of bss, so the default 64 MB of used memory fits. On the AYN Thor the layout works as guessed (footprint 3.1 GB, no refused map), and the default texture uploads draw right (no `tex_flush_upload` or `tex_dirty_upload`).

## Open

- Not tested: saves across a relaunch, Qualcomm's system driver, play past the first stage, a 10-minute session.
- Companion: none.
