# Mario vs. Donkey Kong (`0100B99019412000`)
<!-- games table row: build=1.0.1 (cartridge base) | sdk=15.3.0 | engine=Nintendo (sead / agl / gsys) -->

Update 1.0.1 (v65536) over the cartridge base game (an .xci), SDK 15.3.0. Nintendo's sead / agl / gsys engine (`ainb` AI scripts, `bgyml` parameters) on NVN. Modules `main`, `subsdk0` (the SDK's movie library, NintendoSDK_movie 15.3.0: `movie::Extractor` and `movie::Decoder`) and `sdk`. Plays on the iPhone (IPA 1.6 GB); 60 fps.

On the Mac: the opening movie with its sound, the title (Press L+R), file select, the play style choice, the first cutscene, level 1-1 (both colour switches, the spring, a time-out and its restart), the pause menu, leaving the level, level select and the save it shows in file select. 60 fps (frame interval p99 about 17 ms), sound, about 1 GB resident in the level and flat while it runs (0.95 GB of Metal allocations), CPU about 30% of a core; no red line on that route.

## Android cartridge build

Version 1.0.0 (v0) has a different `main` from 1.0.1 but shares `sdk` and `subsdk0`. The profile registers the exact three module IDs; the package and shader tables stay based on 1.0.1. The cartridge now launches without the untested-version prompt.

On AYN Thor (Snapdragon 8 Gen 2, 12 GB, Android 13) with Turnip 27.0.0-R2 (Mesa 27.0.0-devel, `git-2648b2059f`), the opening and both rooms in Classic level 1-1 ran at the game's own 60 fps. Three gameplay samples totaled about 10 minutes 20 seconds, with a 16.67 ms median and peak sampled PSS of 1607 MiB. The Qualcomm system driver (Vulkan 1.3.128, build `69e13475cb`) also reached level 1-2.

A full split from the 1.0.0 cartridge found all 12,691 stage-and-key entries in the 1.0.1 shader map, with no extras. With the base and v65536 update imported together, the default pack and launcher select `65536 (1.0.1)` and the updated game renders its opening on Turnip R2 without cheats.

A separate cold-cache Turnip R2 run of 1.0.0 (local host `8b1a565d4e76`) cleared 1-1, 1-2 and 1-3 and reached the second room of 1-4 in about 31 minutes. It did not reach later worlds, the boss or an escort stage. A long run on the Qualcomm driver is still unverified.

## What it needs

The provisional profile's guesses held, with `render_cond` added and two host changes in the movie decoder.

| Setting | Where | Why |
|---|---|---|
| `render_cond` (host default) | none | the game skips clears under render conditions (`SetRenderEnableConditional`), as Tears of the Kingdom ([0100F2C0115B6000](../0100F2C0115B6000/README.md)) and Animal Crossing: New Horizons ([01006F8002326000](../01006F8002326000/README.md)) do; without evaluating them every level was black behind its HUD |
| `sys_resource 0x0` | `game.tsv` | the NPDM declares no system resource, so `IsVirtualAddressMemoryEnabled` is false, as on Horizon: no virtual address memory. The game sets a 3.14 GB heap (pool − used memory) |
| 4 GB layout: `mem_reserve 0x100000000`, `mem_alias 0x10000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000` | `game.tsv` | 256 MB in front + 256 MB alias region + 256 MB stack region + 3.25 GB heap region |
| `shader_groups` (one group per RomFS top folder, `/Model/` … `/GameParameter/`) | `game.tsv` | see [Files and shaders](#files-and-shaders) |

No `pad_layout`: the virtual gamepad starts in the default 2D layout.

## Movies

The cutscenes are MP4 files (`Movie/*.mp4`, H.264 1080p and AAC stereo) played through the SDK's movie library, their sound through an AudioOut of the game's own.

- **Resolved: a crash in the game's heap free (`sead::ExpHeap`) on a movie thread, a second into the opening movie (`Movie/Cutscene01.mp4`), at the same address every boot** (`pc=main+0x42f980`, a free-list unlink through a link of 0x3f, `addr=0x47`). The game's movie player keeps the outputs it holds in a ring of 32 entries {u32 output index, u32 flags, u64 time} per track (`main+0xe93d4c`: 0x200 bytes) and pushes with no bounds check (`main+0xe94140`). The host's audio decoder offered 64 outputs, so the 33rd outstanding one, index 63, went past the ring into the heap. The console's AAC decoder cannot offer more than 32, or the game would overflow there too: AAC decoders now have 32 outputs (`MD_NOUT_AAC`; Monster Train 2 peaked at 30 held), Vorbis keeps 64.
- How it was traced: `DM_PROBE_WATCH` on the link broke the movie's file reads (the page also held a 64 KB read buffer, and `read()` into a protected page fails with EFAULT), so the movie stopped and nothing crashed. `DM_PROBE_POLL=<address>+8=3f` (a snapshot only at the change to that value) showed the link being written right after the block was relinked; the values around it were the ring's entries.
- **Resolved: the movie then froze on its first second, its sound decoder full and the game taking no more audio.** The player opens its own AudioOut (`main+0xe92c2c`), sizes its buffers by the audio decoder's `GetOutputBufferSize`, decodes straight into them (`SetDataAndCapacity` with that size) and appends each whole, advancing its audio clock by size / 4 samples (`main+0xe92a74`). The host answered 128 KB, a bound for any Vorbis packet, so every 4 KB AAC frame played as 0.68 s and the clock crawled (a temporary log of `AppendAudioOutBuffer` showed 131,072-byte buffers). An AAC decoder now reports one frame: 1024 samples per channel, 2048 with SBR (object type 5 or 29 in the AudioSpecificConfig), which is what each output holds; Vorbis keeps the bound, its packets vary in length.

## Rendering

- **Resolved: level scenes black behind the HUD** (`[RED] SetRenderEnableConditional: the host draws anyway`): fixed by `render_cond`.
- **Resolved: advanced blend modes.** The level sets `nvnBlendStateSetAdvancedMode 8` (SRC_OVER) on one blend state. The host used to log it and blend with the state's own functions, which the hardware ignores while an advanced mode is set. The Porter-Duff modes now blend with the fixed-function factors they amount to (`blend_st` in `nvn_obj.h`, `adv_blend` in `nvn_mtl.m`).

## Files and shaders

- 3,162 RomFS files (1.26 GB), nearly all zstd (`.zs`), as Wonder's ([010015100B514000](../010015100B514000/README.md)). The profile's `romfs_marker` is `Model/World08_Textures.bfres.zs`.
- **Current:** 12,691 BNSH / BAHS programs (8,053 pixel, 4,587 vertex, 51 compute): the models' own shader archives in `Model/` (8,390), agl's in `Lib/` (3,520), effects, `Shader/`, layouts and 40 in `main`. All translate.
- Prewarm list: recorded from a fresh save over the route above (550 lines); with it nothing was built on demand on that route.

## Frame rate

The game steps its logic once per update, and its framework makes one update per presented frame. On the Switch it always makes 60 fps, so an update is 1/60 s. When frames take longer than 16.7 ms, its own controller (`main+0x438100` sets the interval) switches to present interval 2: 30 fps, and the game runs at half speed. On an Anbernic RG406V (Mali-G57) it switched dozens of times on the way into level 1-1 with only 5 to 6 ms of GPU work a frame, and stayed at 30 in the level.

The framework can make two updates before a present. The patch by Filip722 ([peanuts-kits#24](https://github.com/davdxpx/peanuts-kits/pull/24), `patches.tsv`) asks for the second one whenever a whole tick of real time is due: never at 60 fps, every fifth frame at 50, every frame at 30. The fraction of a tick is kept from frame to frame in the frame step state page, and at most three ticks are owed, so a loading pause is not caught up. At most two are paid ahead: a display a little faster than 60 Hz takes frames faster than the clock, and without that bound the game ran slow for seconds after a change to 30. Both updates run before the wait for the display. Under 30 fps the game still slows down. On an AYN Thor (1.0.1, Turnip, 18 ms added to every frame) the clock counted 50.159 seconds in 50.153 real ones at 38.9 fps, and the level's countdown fell by 30 in 30 seconds (Filip722's measurement). Version 1.0.0 has the same four sites 0x10 bytes earlier. **1.0.0 with the patch is not measured on a device yet.**

With the speed right at every rate, the frame rate is a choice: 60 (the default), 45, 40 or 30 in Game settings and the in-game panel (`fps_limit`, `fps_step_elapsed`). The Mali-G57 starts at 30: it makes 42 to 50 fps in level 1-1, and a steady 30 looks calmer than a rate that wanders below 60. The rule goes by the product ID in the Vulkan device ID, which does not say how many cores the GPU has. While a movie plays every device is held at 30 fps; the speed stays right. A main without the patch (another version, or a game prepared before it had the patch) is not limited below 60, where it would only run slow (`pn_sched_rate_limit`).

`present_interval display` presents each frame as soon as it is done, so a frame that takes 18 ms costs 7 % of the speed instead of half. On the RG406V (build `de7fd43a1e`, 2026-12-22) most light scenes hold 60.0 fps and level 1-1 went from 30 to 37 fps. A small first part of each submission (`DM_VK_CHUNK_FIRST`, 24 draws, since 2026-12-22 the default with Arm's own driver) makes that 41.8 fps, and `DM_RES_SCALE=0.75` on top 49 fps (GPU 13.8 instead of 17.2 ms). `DM_PRESENT_INTERVAL=game` restores the game's own interval.

`tail_release on` lets the game go on while the GPU still draws the end of its frame. The game waits for each frame before it makes the next one. The end of the frame is post-processing, which needs only a few small buffers of the game's memory. The replay copies those, so the wait ends where the post-processing begins. On the RG406V level 1-1 of version 1.0.0 went from 41.9 fps to 49.9, 49.6 and 49.3 fps in three runs (2026-12-23); 1.0.1 was not measured. `DM_NVN_TAIL_RELEASE=0` turns it off.

`tail_declared_sizes on` is needed for that. The post-processing reads storage buffers, and the replay copies each by the size the game declares for it, and 4 KiB more. A shader that read further would get wrong data. To make such a read show, the memory behind every copied buffer was filled with poison (`DM_NVN_TAIL_RELEASE=3`). Two pictures of level 1-1 (1.0.0) with poison were compared with two without it, all with the switch on: no fault showed. In one more run the switch was changed while the game ran: 21 pictures of level 1-1, its pause menu and a restarted level with it off, on and with poison. They differ no more than two pictures with it off do (pause menu: 0.02 to 0.09 % of the pixels, 0.04 % between two with it off). Other levels have not been compared. 25 minutes with it on ran at 54.2 fps over all scenes, 46.7 with it off. On the AYN Thor (Adreno 740) both Turnip and Qualcomm's driver hold 59.8 fps with and without it; with Turnip it does not act, since the host signals the timelines there.

## Input

- The pad only (`main` imports no touch screen). The title asks for L+R.

## Mac routes

- The work folder's `run/boot.sh <log> [secs] VAR=…` runs `build/konghost`; `run/ctl.sh` / `run/step.sh` drive a run started with `DM_CTL`.
- The opening movie plays at every boot and Plus skips it (about 18 s in); then L+R on the title, A for file 1 (level select) and A for level 1-1, which starts about 15 s later.
- In level 1-1, `LRight~0.3`, `LRight+A~0.25` hits the blue switch and `LRight~0.55`, `LRight+A~0.15` the red one.

## Found on this game

General host changes first needed here; each applies to every game:

- **32 outputs for AAC movie decoders and one AAC frame from `GetOutputBufferSize`** (`MD_NOUT_AAC` in `host_os/movie.rs`): [AAC decoders offer at most 32 outputs](../../peanuts-docs/reference/movies.md#aac-decoders-offer-at-most-32-outputs), [AAC output buffer size is one frame](../../peanuts-docs/reference/movies.md#aac-output-buffer-size-is-one-frame).
- **Advanced blend modes** (`blend_st`, `adv_blend`): [Advanced blend modes as Porter-Duff factors](../../peanuts-docs/reference/rendering.md#advanced-blend-modes-as-porter-duff-factors).
- **A value filter for `DM_PROBE_POLL`** (`=<value>`, for a word that changes often before the bad store): [05, Probes without a debugger](../../peanuts-docs/agents/05-debugging.md#probes-without-a-debugger-dm_probe).

## Status

- **Android (1.0.1, `v65536`):** playable at locked 60 fps with sound, cutscenes, and 0 `[RED]` log lines on Turnip Duo v5.1. All 12,691 shaders translate and validate (`spirv-val --target-env vulkan1.3`, 14,697 modules). The targeted shader split uses 646 of 3,162 RomFS files ([shader_files.tsv](shader_files.tsv)): 2.02 s targeted vs 4.87 s full scan on a PC, tables byte-identical to the profile.

## Tested on

- **Moorechip Retroid Pocket Duo** (Adreno 722, 8 GB RAM, Android 16 / SDK 36), Turnip Duo v5.1 (`Mesa 27.0.0-devel`, `git-74920caaa0`), `peanuts-native-0.1.11-dev` (`052a0d193e19`): 1.0.1 (`v65536`, `main=43ae51ee9766867d`), opening cutscene through title and gameplay, 7,788 frames counted (17 dropped), 60.0 / 60.2 / 63.4 fps (min / median / max), frame time p50 16.60 / 16.61 / 16.63 ms, p95 16.84 / 16.98 / 20.20 ms, memory footprint 620 / 1,011 / 1,176 MiB, 0 `[RED]` lines, 284 prewarm pipeline keys recorded.

## Builds

- `v65536` (1.0.1): `main=43ae51ee9766867da5f1272ca0d3d8a6`, `subsdk0=34577ede441d6dddaa1af845b7869356`, `sdk=d5a1029a57d8cd4fdf4eacad87b0cfd0` (verified on Android).

## Open

- `game.tsv`'s header says the game plays on the Mac and does not mention the iPhone, where it plays.
- Android: Qualcomm system driver run not checked yet.

On the release list from 0.2.0 (`release/release-titles.txt`, so in the default APK). <!-- on the 0.2.0 release list -->
