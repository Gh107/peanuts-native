<!-- DRAGON BALL: Sparking! ZERO (010035F022078000) -->
# DRAGON BALL: Sparking! ZERO (`010035F022078000`)
<!-- games table row: build=1.0.0 (base) | sdk=14.3.0 | engine=Unreal Engine 4.27 | comment=PEANUTS: Peanuts-only profile -->

Base 1.0.0 (`v0`), SDK 14.3.0 (`14_3_0`), Unreal Engine 4.27 (IoStore containers beside `.pak` archives, `FMallocBinned3`), NVN, CRIWARE sound and Sofdec VP9 movies.

<!-- 60 fps (patches.tsv) -->
**Status:** boots and plays battles on Android (tested on Xiaomi `25053PC47I`, Adreno 825, Turnip `Turnip_Adreno_Driver_T30_Mr_Purple_666_` and Qualcomm system driver) at 60 fps (`fps_target 60`, `fps_modes 60`, [`patches.tsv`](patches.tsv) bypassing `bUseFixedFrameRate`) with sound, movies and save commits working.

## Builds

| Version | Display | `main` | `subsdk0` (`NintendoSDK_movie`) | `sdk` (`nnSdk`) |
|---|---|---|---|---|
| `v0` | `1.0.0` | `764daf48e0d3500e369c1baffa5159d6` | `c781dd63daf0ddcdb9975da50a198f93` | `2aef2cffb104ee7c9e212fd2f4c731e9` |
| `v327680` | `2.0.76` (Android bring-up) | `68edafd68c7bc1a1af50b82aac838018` | `c781dd63daf0ddcdb9975da50a198f93` | `2aef2cffb104ee7c9e212fd2f4c731e9` | <!-- 2.0.76 bring-up -->

<!-- 2.0.76 bring-up -->
### Update 2.0.76

The build IDs and update shader metadata come from [nxnative at `2f959ede5f1e`](https://github.com/seedds/nxnative/tree/2f959ede5f1e08f10fe214e2e61933a051bdd515/dm/games/010035F022078000) (MIT, seedds and contributors). Its notes identify Unreal Engine 5.1.1 and describe a macOS run into the tutorial with six add-on packages. Two add-on notices appeared, and character selection with add-on characters is still open there.

The combined map has 15,293 keys. Of those, 13,318 are shared, 451 belong to `v0` and 1,524 belong to `v327680`. Version-only sources carry `/v0/` or `/v327680/`, so a pack may omit the other version's keys. The map keeps the base package slots and appends the new keys in Peanuts' package groups. Both source profiles have the same compute facts and empty supplemental pipeline-pair tables. The ordinary vertex/pixel table is the union of the two observed pair tables.

Local NUP imports confirmed the three Build IDs for each version. The Oodle split matched all 13,769 base keys and all 14,842 update keys. The facts and pairs from both splits matched the profile. The update NUP imported 12 add-ons. The Android rewriter found both allocator constructor calls and the Unreal engine region in both versions. It applied the 11 fixed-rate cuts to the base build only.

On an AYN Odin 2 Portal (Android 13, Adreno 740, Turnip T30 `26.3.0-T30-1.4.359`), the update loaded all 14,842 shaders and the game enumerated 12 add-on packages. Both Anime Music Pack files mounted and the game showed the applied-content notice. An offline match in City Ruins used Gohan Beast and Goku (DAIMA), Super Saiyan 4, and reached the victory screen with save commits. The sampled frame rate in combat was around 30 fps. The match had no time limit, and simulation speed was not measured.

A separate device job in a new folder finished with `try_anyway=false`. Its split matched the v327680 profile and its pack listed all 12 add-ons. The Android packer reused matching rewritten modules and shader data from its cache.

On the same Odin, Qualcomm 676.53 (Vulkan 1.3.128) reached the menu and entered City Ruins. The selection background rendered green and the fighters rendered as black silhouettes. The match crashed in the driver's `vkCmdPushDescriptorSetKHR`. A repeat with background pipelines disabled still showed black fighters. Turnip T30 completed the match on this device.

With the base NUP, a separate save and Turnip T30, the same APK loaded the v0 library with zero add-ons and reached the tutorial. Five-second tutorial samples measured 59.9–60.1 fps. On the same Odin, three starts of v0 with Qualcomm 676.53 crashed before combat, including one with synchronous pipeline creation. Two reached the menu and drew recognizable character models. The reported fault PCs were in the guest main module. A later test on Turnip T30 confirmed Teen Gohan's Super Saiyan 2 proficiency star persisted after restarting.

<!-- frame-rate behavior by game version -->
## Frame rate

- **Base 1.0.0:** 60 fps (`fps_target 60`, `fps_modes 60`, [`patches.tsv`](patches.tsv) on `v0` `main` `764daf48e0d3500e369c1baffa5159d6`).
- **Update 2.0.76:** The build-gated `fpslocker target_f32` profile row writes `GEngine->FixedFrameRate` for `main` `68edafd68c7bc1a1af50b82aac838018`. The game's setter at `main+0x1e1e904` follows the GOT slot at `main+0x8dbfb40` to the global that holds the `GEngine` pointer and writes the rate at `GEngine+0x9c8`. A second build-gated FPSLocker row writes the interval to both copies of Unreal's `rhi.SyncInterval` through the value pointer at `main+0x99ab2e8`. The 60 fps mode uses a one-vsync interval. The v0 code cuts apply to the base build.
- On the Odin 2 Portal with Turnip T30, a timed 2.0.76 match at the 60 fps target showed the battle clock going from 42 to 26 in 15.93 seconds of wall time. The rebuilt Android host applied the lock from the profile and showed 60 fps in active combat with a separate test save. A subsequent full timed match on Planet Namek in that APK reached the victory scene and saved. Combat windows measured 58.9–60.0 fps, and the clock went from 179 to 4 in 182.90 seconds of wall time. Start and victory scenes played, and the audio stream reported zero underruns in 58,000 callbacks between match launch and the result save. The tester confirmed that music and hit effects sounded balanced. A separate Cell Games Arena match at 60 fps matched the sampled introduction shots and Goku victory pose in a PC recording with the same lead fighters. The tester reported smooth playback and no perceptible speed-up in the cinematics they tried. The victory scene's duration and a direct Switch comparison remain unmeasured. With Game owned on the same hardware and stage, the same lead fighters reached the same victory scene at 29.6–30.0 fps. The clock went from 177 to 3 in 177.92 seconds of wall time. The reserve lineup and fight events differed across runs. In one Land of the Kais match, a live switch from 60 to 30 and back to 60 fps gave clock readings of 55 to 44 in 10.992 wall seconds, 40 to 22 in 18.015 seconds, and 18 to 2 in 16.806 seconds, respectively.
- A Peanuts Native 0.1.9 development APK ran 2.0.76 on the same Odin with Turnip T30. The profile applied 60 fps to Unreal automatically, mounted 12 add-ons, and reused the ABI-compatible shader library with matching profile inputs (14,842 shaders, 23,200 modules). The tester played several DAIMA fighters. The tester also confirmed that selecting Game owned in the in-game Performance menu returned 2.0.76 to 30 fps. The log recorded 58.9–60.1 fps once gameplay was underway (16.6–17.0 ms) and no pipeline creation failures in the sampled interval.
- An Android APK built from Peanuts dev at deb63c9b4236 with the original host-table lock played 2.0.76 on the same Odin and Turnip driver using the existing ABI-compatible shader library. It mounted 12 add-ons and measured 59.0–60.0 presented fps in the sampled City fight, with no pipeline creation failures reported.
- A follow-up APK built from Peanuts dev at bb79ff017d50 exercised both build-gated FPSLocker rows on the Odin 2 Portal with Turnip T30. Version 2.0.76 mounted 12 add-ons and presented 59.4–59.5 fps (16.8 ms) in the sampled City fight, using the existing ABI-compatible shader library. Selecting Game owned was queued for the next start. After relaunching, FPSLocker was disabled and the same fight mode ran at around 30 fps.
- The following engine settings and code cuts describe the base build.
- `DefaultEngine.ini` sets `bUseFixedFrameRate=True` and `FixedFrameRate=30.0`, while `SwitchDeviceProfiles.ini` sets `rhi.SyncInterval=2`.
- Raising `t.MaxFPS` / `rhi.SyncInterval` (`host_os/fps_lock.rs`) alone leaves the game at 30 fps; cutting only the 5 `bUseFixedFrameRate` (`[GEngine+0x9c4]` bit 6) branches in `UEngine::UpdateTimeAndHandleMaxTickRate` (`0x4094f30`, `0x4094fb0`, `0x4095190`, `0x4095248`, `0x4095278`) reaches 60 fps at 2× speed because 6 Spike Chunsoft functions (`0x17dbc80`, `0x17dcaf0`, `0x17ea0b0`, `0x1817390`, `0x196bf38`, `0x3b34398`) still read bit 6 and fall back to the 30 Hz step.
- Cutting all 11 bit-6 checks routes both `UpdateTimeAndHandleMaxTickRate` (elapsed `DeltaTime`) and Spike Chunsoft's `1.0f / 60.0f` battle step (`0x17dbc84`, `0x17ea0b4`) onto the 60 Hz path; `fps_modes 60` restricts the Android launcher selector to 60 fps (and `Game owned`) so the fixed 60 Hz battle step does not run fast at higher caps.
- Measured on Xiaomi `25053RT47C` (Adreno 825, Turnip `26.3.0-T30`, Android 17): `60.0` fps (`16.7 ms` frame time), `0` audio underruns across 62,000+ callbacks, and 1.00× battle clock speed (`180 → 171` in `00:09` real time).

## Shaders

- **13,769 shaders** (`1,215` compute, `2` geometry, `9,271` pixel, `3,281` vertex) extracted from `ShaderArchive-Global-` and `ShaderArchive-` IoStore archives (`packer/shader_split.py`, Oodle-compressed).
- All 13,769 shaders translate and pass `spirv-val --target-env vulkan1.3` (`21,634` modules).

## Memory

- `mem_reserve 0xF0000000`, `mem_alias 0xC8000000`, `mem_stack 0x10000000`, `app_pool 0xCD500000`, `sys_resource 0x1E00000` (30 MB declared in `main.npdm`).
- `nninitStartup` asks for a 62 GB engine region (`packer/ue_region.py` caps it to 2.81 GB inside the alias region).
- `FMallocBinned3` constructor (`main+0x1e169cc`, vtable `0x8624128`, slot 19) is called from **two** sites (`main+0x1db9b10` and `main+0x1dba028`); both calls are cut to `nop` with `OBS_UE_MALLOC` (`packer/ue_malloc.py`, `packer/patch_nso.py`) so Unreal runs on the host malloc zone (`hle_uemalloc.c`).

## Found on this game

- **Multiple `FMallocBinned3` constructor call sites (`packer/ue_malloc.py`, `packer/patch_nso.py`):** this build calls `0x1e169cc` twice during allocator initialization (`0x1db9b10` and `0x1dba028`); cutting both call sites prevents a null-pointer dereference at `main+0x423e0d8` (`addr=0x3090`).
- **Compute texel-buffer writes & async pipelines:** setting `DM_VK_TBUF_GW=1` and `DM_VK_PSO_ASYNC=0` prevents skipped draw calls and missing cel-shaded battle slashes/auras on Android.

## Open

<!-- Turnip observations for update 2.0.76. -->
- **Dark landscape terrain around arenas:** `DefaultEngine.ini` enables Runtime Virtual Textures (`r.VirtualTextures=True`, `PF_DXT5` / `PF_BC5` pools); the immediate landscape ground plane renders dark/black on both Turnip and Qualcomm drivers while characters, arena geometry, sky and effects render normally. The Vulkan log confirms that the backend already retypes the page-table fragment shader `17eda07e4bac39f8` to write an unsigned integer attachment. On the Odin with 2.0.76 and Turnip T30, Land of the Kais drew the terrain with visible texture in character selection and combat. The `SW_Map007_Landscape.umap` fragment shaders sampled a 512 by 512 integer page table and two 4488 by 4488 tile caches with image data. A visibly affected Android scene remains to be isolated.
