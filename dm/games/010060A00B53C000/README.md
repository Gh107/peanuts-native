<!-- PEANUTS: a new profile, made in Peanuts from the NSP script's provisional one and run on Android only -->
# Broforce (`010060A00B53C000`)

Update 1.1.3167 (v327680) over the base game, SDK 5.4.0, on NVN. A Unity 2017.4.7f1 game (Free Lives; published by Devolver Digital), IL2CPP, with FMOD for audio. Modules `main`, `subsdk0` (NintendoSDK_movie) and `sdk`. The profile is the NSP script's provisional one with `mem_used` set ([What it needs](#what-it-needs)). Only this update is registered in the profile; the update holds the whole RomFS.

Not run on the Mac or an iPhone: everything below is from Android ([Tested on Android](#tested-on-android)).

## What it needs

| Setting | Where | Why |
|---|---|---|
| 3.25 GB layout: `mem_reserve 0x100000000`, `mem_alias 0x10000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000` | [`game.tsv`](game.tsv) | the provisional layout (the survey's guess), which holds: the game sets a 3.12 GB heap in the 3.25 GB heap region |
| `sys_resource 0x0` | `game.tsv` | the survey's value |
| `mem_used 0x5a00000` | `game.tsv` | the rewritten modules' used memory, from `dm/games/profile_guess.py` `mem_used` on the Android pack. The NSP script writes it after the Mac rewrite, which did not run here; Pepper Grinder crashed in `nninitStartup` without it. Set before the first run, so the game was not run without it |
| `shader_groups /Data/=data` | `game.tsv` | Unity's data folder, as the survey wrote it |

## Files

- RomFS: 35 files, 0.44 GB, all under `Data/`: `Data/StreamingAssets/` holds 19 files (0.39 GB), 16 of them `.assetbundle` files; 17 files in all are UnityFS, one is an FMOD file. `Data/` itself holds the 4 `.assets` files, `Data/Resources/` Unity's `unity default resources` and `unity_builtin_extra`, and `Data/Managed/` 2 files.

## Shaders

- **Current:** 764 shaders (380 vertex, 372 pixel, 12 compute), from Unity Shader objects in 15 RomFS files (760) and GLSLC outputs in `main` (4), read by `unityfs.py` with no change to it. On Android all 764 translate and pass `spirv-val` (Vulkan 1.3); the library is about 1 MB.

## Tested on Android

The test app with this profile only (`-PnxGames=010060A00B53C000`), the pack made on a Mac from the `.nup` of the base and the update; the build IDs are the `build` row's (`main` `e6f75241…`, `subsdk0` `41097c43…`, `sdk` `26ffb122…`). Of what a readiness row could ask for, it needs shader draw parameters (380 vertex modules) (`dm/tools/library_caps.py` on the v327680 Android library, 764 modules: 380 vertex, 372 pixel, 12 compute); 1 compute module uses subgroup ballot, shuffle and vote; no module uses more than Vulkan's minimum shared memory.

| Device | Driver | Readiness | Result |
|---|---|---|---|
| AYN Odin 2 (Snapdragon 8 Gen 2, Adreno 740, 11.0 GiB, Android 13) | Qualcomm (Driver Build 1a285a84ae, I2991b7e11e, dated 06/04/23; compiler E031.41.03.36; driver version 0x802a4000, 512.676; Vulkan 1.3.128) | passes | a new save, the start of the first level played by hand: about 1.7 minutes, 60 fps median (frame time p50 16.66 ms, p95 window median 17.56 ms, worst 36.97 ms; slowest 796 ms at a load), 11 of 5,986 frames dropped (0.18 %), footprint 920 MB typical and 1.11 GB peak, no crash |
| AYN Odin 2 | Turnip T30 (PurpleVK 26.3.0-devel, git-62ac221a33; package 26.3.0-T30-1.4.359; driver version 0x6802063; Vulkan 1.4.359) | passes | the first level played through, up to and including the first bruiser level: 10.8 minutes without a break (about 45 s of it the start and the first load), 60 fps median (frame time p50 16.66 ms, p95 window median 17.77 ms, worst 27.92 ms; lowest fps report 57.1; slowest 806 ms at the first load), 28 of 38,680 frames dropped (0.07 %), footprint 1.37 GB typical and 1.40 GB peak, no crash |

Neither run has a `[RED]` line besides the Mac-only counters that are not on Android. Input was the Odin 2's built-in controls; the touchscreen was not used.

**Frame rate.** The game presents at 60 fps on its own and held it on both drivers; the host's present cap does not apply (`this main has neither a frame step nor an engine frame limit`), so the profile offers no cap. The game has no on-screen timer and the host has no game-speed line for it, so game speed is not measured (see Open).

**Memory.** The peak footprint was 1.11 GB (Qualcomm's driver, a short run) and 1.40 GB (Turnip) on the 11.0 GiB Odin 2.

**Fast Prepare.** [`shader_files.tsv`](shader_files.tsv) names the 15 of 35 RomFS files that hold shaders. On a Mac, a full split of 1.1.3167 (with `DM_SPLIT_FILES`) took 2.8 s and a targeted one (`DM_SPLIT_TARGETED=1`) 2.6 s; both found the same 764 shaders and wrote the same `shader_map.tsv`, `shader_facts.tsv`, `shader_pairs.tsv` and `pso_pairs.tsv`, byte for byte, and they are the profile's.

On the release list from 0.1.10 (`release/release-titles.txt`, so in the default APK), with no readiness row. <!-- PEANUTS: on the 0.1.10 release list -->

## Open

- **Android, not checked.** Game speed (the game shows no timer and the host has no speed line for it); the game without `mem_used`; levels past the first bruiser level; local co-op with more than one controller; Turnip or Qualcomm's driver on any other device; phones with less than 11.0 GiB `totalMem`; a run killed by Android and resumed; the touchscreen and remapped controls; the other languages.
- Mac and iPhone: not built or run from this profile.
