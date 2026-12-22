# Unicorn Overlord, Asian release (`010054B01AD92000`)
<!-- games table row: name=Unicorn Overlord, Asian release | sdk=16.2.4 | engine=Vanillaware's engine -->

Update 1.05 (v262144) over the base game, SDK 16.2.4: the Korean / Chinese release, under its own title ID. Vanillaware's engine on NVN, as in the western release ([010069401ADB8000](../010069401ADB8000/README.md)), whose note covers the engine. Modules `main` and `sdk`. `sdk` is the western build (`12f16103…`); `main` (`9c3116f0…`) is not the western 1.05's (`c841ffe2…`), so the NSP script's lookup by main build ([`same_build`](../../scripts/build_ipa_from_nsp.py)) does not find the western profile for it. On the Mac it plays from the logos through the title and a new game into the opening story scene, in Korean, with no red line. On Android a source-built Peanuts Native 0.1.11-dev app reaches the title menu on an AYANEO Pocket S2 with Turnip; longer play remains open. The IPA packs; not run on the iPhone yet.

## What it needs

The western profile's keys as they are: `mem_used 0x5c00000` and the 4 GB layout (`mem_reserve 0x100000000`, `mem_alias 0x10000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000`), with this release's title ID and build row ([`game.tsv`](game.tsv)). The western note's [What it needs](../010069401ADB8000/README.md#what-it-needs) says why. The `sdk_patches.py` node area cut for `sdk` build `12f16103…` applies to it as to the western release.

The 64 KB alignment of large allocations that the engine's ring heaps need is the host's default for every game since #2073 (`crates/rt-memory/src/sa_align.rs`), so the profile no longer sets `alloc_big_align`.

No `patches.py`, no `pad_layout` (the iPhone pad starts in the 2D layout).

## Files and shaders

- The data is in 5 CRI CPK archives: `Unicorn.CPK` (the `romfs_marker`), `UnicornPatch.CPK`, `Unicorn_KO.CPK`, `Unicorn_CN.CPK` and `Unicorn_TW.CPK`. The game's languages are ko, zh-Hant and zh-Hans (no en-US); the NSP script picks ko.
- Shaders: GLSLC outputs in `main`, with the same keys as the western release's: 1,725 shaders, and the data rows of `shader_map.tsv`, `shader_pairs.tsv` and `shader_facts.tsv` are identical to the western profile's. `shader_map.tsv.conflicts.tsv`, `bf_want.tsv` and `pso_manifest.tsv` are the western ones (empty).
- Both DLC NSPs (`010054B01AD93001`, `010054B01AD93002`) are licences only: their RomFS holds just the SDK's placeholder file, as in the western release.

## Mac routes

- The western route works as it is: `DM_KEYS=f2400:A*20/300` reaches the opening story scene by frame 5,000.

## Android validation

- A source-built Peanuts Native 0.1.11-dev app from `dev` commit `abd711a` completed an on-device build of the base game, update 1.05 and both licence DLCs. The launcher detected update version 262144 and DLC title IDs `010054B01AD93001` and `010054B01AD93002`.
- On an AYANEO Pocket S2 (Android 14, 7.1 GiB usable), the game passed the CRIWARE logo and reached the title menu with Turnip Adreno Driver T30 (`26.3.0-T30-1.4.359`). A repeat capture rendered the opening scene at 60 FPS; the run log recorded 1,200 frames, no failed graphics pipelines and a 3,217 MiB process footprint.
- [Device report and title-screen capture](https://github.com/igawa6/peanuts-native/issues/1746). The system driver, longer exploration and a battle, save/load, and in-game entitlement checks for both DLC licences remain open.

## Found on this game

Nothing: no host change was needed.

## Open

- Not run on the iPhone.
- Only the merged 1.05 copy is extracted; the base game's own build IDs are not registered.
- On the Mac, tested only to the opening story scene; on Android, tested through the title and into the opening scene with Turnip. No Android system-driver run, battle, saving or loading yet.
- The two licence DLCs were detected and linked during the Android build, but their in-game entitlements have not been checked.
