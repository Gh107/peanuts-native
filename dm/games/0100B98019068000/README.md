<!-- PEANUTS: a new profile, made in Peanuts from the NSP script's provisional one and run on Android only -->
# Pepper Grinder (`0100B98019068000`)

Update 1.0.4 (v262144) over the base game, SDK 16.2.4, on NVN. A Construct 2 game (Ahr Ech; published by Devolver Digital) on MP2 Games' Switch runtime, Chowdren: the game's events are compiled to C++ (`main` names `Chowdren` and `Made with Construct 2`), with the runtime's own audio (`ChowdrenAudio`) through AudioOut. Modules `main` and `sdk`. The same runtime as [Baba Is You](../01002CD00A51C000/README.md) (Clickteam Fusion there), and its files are laid out the same way: one `Assets.dat` in the RomFS root holds the assets and the shaders. The profile is the NSP script's provisional one with the shader group and `mem_used` set ([What it needs](#what-it-needs)). Only this update is registered in the profile.

Not run on the Mac or an iPhone: everything below is from Android ([Tested on Android](#tested-on-android)).

## What it needs

| Setting | Where | Why |
|---|---|---|
| 3.25 GB layout: `mem_reserve 0x100000000`, `mem_alias 0x10000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000` | [`game.tsv`](game.tsv) | the provisional layout, which holds (Baba Is You's too): `main` sets a heap of the pool − the used memory reported − its 91 MB of bss |
| `sys_resource 0x0` | `game.tsv` | the NPDM declares 0 MB of system resource: `IsVirtualAddressMemoryEnabled` is false, as on Horizon |
| `mem_used 0x54f4000` | `game.tsv` | the rewritten modules are over the default 64 MB; the value is `dm/games/profile_guess.py` `mem_used` on the Android pack's rewritten modules. Without it the game asks for a 3.05 GB heap (`SetHeapSize 0xc3800000 + modules 0x50f4000 > app pool 0xcd500000 (used memory reported 0x4000000 + bss 0x5b0c000)`), and its allocator's first clear of that heap runs into `main`'s code: `CRASH sig=11 addr=main+0x13000 pc=sdk+0x11f80c` in `nninitStartup`, before any frame |
| `shader_groups /Assets.dat=assets` | `game.tsv` | every shader is in the root `Assets.dat`; the provisional guess (`/`) is the whole RomFS. Same shader keys either way |

## Files

- RomFS: 15 files, 0.15 GB. `Assets.dat` (160 MB, the RomFS marker) is Chowdren's asset file: a table of (offset, size) pairs of 32-bit words at its start, 10,546 entries, then the data. The 14 `.txt` files are the languages.
- Entries 10523 to 10541, at the end of the data (`0x98814a0`–`0x98ac96c`), are the shaders: each is a 4-byte length and then a whole GLSLC output (magic `0x19866891`) of one program, a pixel shader's control section and code area and a vertex shader's.

## Shaders

- **Current:** 19 GLSLC outputs in `Assets.dat`, one program each, give 21 distinct shaders (19 pixel, 2 vertex), read by the GLSLC reader with no change to it. On Android all 21 translate and pass `spirv-val` (Vulkan 1.3); the library is under 0.1 MB.

## Tested on Android

The test app with this profile only (`-PnxGames=0100B98019068000`), the pack made on a Mac from the `.nup` of the base and the update; the build IDs are the `build` row's (`main` `04585a35…`, `sdk` `12f16103…`). The rewrite cuts nothing in `main`; `sdk` gets the two node-area cuts its build already has in [`sdk_patches.py`](../../tools/sdk_patches.py) (`12f16103…`, Brain Memory Training Academy's and Unicorn Overlord's), with no change to that file. Of what a readiness row could ask for, it needs shader draw parameters (2 vertex modules) (`dm/tools/library_caps.py` on the v262144 Android library, 21 modules: 2 vertex, 19 pixel); no module uses more than Vulkan's minimum shared memory.

| Device | Driver | Readiness | Result |
|---|---|---|---|
| AYN Odin 2 (Snapdragon 8 Gen 2, Adreno 740, 11.0 GiB, Android 13) | Qualcomm (Driver Build 1a285a84ae, I2991b7e11e, dated 06/04/23; compiler E031.41.03.36; driver version 0x802a4000, 512.676; Vulkan 1.3.128) | passes | a new save played by hand, the first minute or so of the first level: about 2.8 minutes, 60 fps median (frame time p50 16.67 ms, p95 window 17.0 ms; slowest 49 ms at the first load), 2 of 10,188 frames dropped, footprint 1.73 GB peak, no crash |
| AYN Odin 2 | Turnip T30 (PurpleVK 26.3.0-devel, git-62ac221a33; package 26.3.0-T30-1.4.359; driver version 0x6802063; Vulkan 1.4.359) | passes | the first two levels played by hand, with deaths, saving and loading the save: 28.0 minutes without a break, 60 fps median (frame time p50 16.66 ms, p95 window median 16.71 ms, worst 16.94 ms; slowest 68 ms), 26 of 100,776 frames dropped (0.03 %), footprint 1.62 GB typical and 1.65 GB peak, no crash. An earlier run of 8.8 minutes gave the same numbers |

The only `[RED]` line in each run is `vk: DrawTexture (op 51) is not on Vulkan yet: skipped from now on`, once, right after the game reads the 1920×1080 screen size; nothing was seen missing on screen (see Open). Input was the Odin 2's built-in controls; the touchscreen was not used.

**Frame rate.** The game presents at 60 fps on its own and held it on both drivers; the host's present cap does not apply (`this main has neither a frame step nor an engine frame limit`), so the profile offers no cap. The game has no on-screen timer or clock and the host has no game-speed line for it, so game speed is not measured (see Open); to the tester, who knows the game on the Switch, it played the same.

**Memory.** The peak footprint was 1.73 GB (Qualcomm's driver) and 1.65 GB (Turnip) on the 11.0 GiB Odin 2.

**Fast Prepare.** [`shader_files.tsv`](shader_files.tsv) names `Assets.dat`, the one of 15 RomFS files that holds shaders. On a Mac, a full split of 1.0.4 (with `DM_SPLIT_FILES`) took 1.5 s and a targeted one (`DM_SPLIT_TARGETED=1`) 1.4 s; both found the same 21 shaders and wrote the same `shader_map.tsv`, `shader_facts.tsv`, `shader_pairs.tsv` and `pso_pairs.tsv`, byte for byte, and they are the profile's.

## Found on this game

- **`mem_used` for a game that sizes its heap from the used memory** (the crash above): the NSP script writes it after the rewrite on the Mac; on Android only, it has to be set by hand from `profile_guess.py` `mem_used`.

On the release list from 0.1.10 (`release/release-titles.txt`, so in the default APK), with no readiness row. <!-- PEANUTS: on the 0.1.10 release list -->

## Open

- **Android, not checked.** Game speed (the game shows no timer and the host has no speed line for it); what the one skipped `DrawTexture` draws (it is not drawn on Vulkan; nothing was seen missing); Turnip or Qualcomm's driver on any other device; phones with less than 11.0 GiB `totalMem`; a run killed by Android and resumed; the touchscreen and remapped controls; the other languages.
- Mac and iPhone: not built or run from this profile.
