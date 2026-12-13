# K-Pop Rising - Dream to Shine

<!-- PEANUTS: Android profile and bring-up notes for K-Pop Rising. -->

## Status

On AYN Thor (Snapdragon 8 Gen 2, Adreno 740, 12 GB, Android 13), Turnip 27.0.0-R2 (Mesa 27.0.0-devel `2648b2059f`) ran for 10 minutes 17 seconds past the opening performance. The run exercised conversations, phone messaging, the wardrobe, and the first rhythm rehearsal, including button and left-stick cues. The game wrote multiple autosaves. Game-owned pacing stayed around 30 fps.

| Driver | Frames sampled | Median | Slowest | Peak sampled game-process PSS |
| --- | ---: | ---: | ---: | ---: |
| Turnip 27.0.0-R2, game-owned pacing | 560 | 33.38 ms | 47.15 ms | 2.31 GiB |
| Turnip 27.0.0-R2, 60 fps rehearsal samples | 224 | 16.68 ms | 32.34 ms | 2.07 GiB at the second capture |

Qualcomm's system driver (build `69e13475cb`, driver ID 8, version `0x802a4035`) reached the menu and entered a fresh game, with black patches on the opening stage that were absent on Turnip. Both driver runs started with fresh pipeline caches. The companion catalog had no entry for this title.

## Frame rate

Game settings offers Game owned and 60 fps. Restart the game when switching between the two modes.

Display pacing alone held at 30 fps on this build. Both Unity startup paths resolve `UnityEngine.QualitySettings::set_vSyncCount(System.Int32)` and pass 2. The Android profile's code plan passes 1 at `main+0x31fc070` and `main+0x31fc380`. The loader checks the exact main build and both expected words before writing. Game owned runs the original instructions and pacing.

On Turnip, the 60 fps test reached 59.8 fps in the rhythm rehearsal and responded to button and stick cues. The tester reported that 60 fps worked well on Thor. The measured 10 minute 17 second session was at the original 30 fps. A timed comparison of note and audio sync is still open.

## Builds

| Version | Main NSO build ID | Engine and SDK |
| --- | --- | --- |
| 1.0.6962 (`v65536`) | `3c966c75aa7f1891bf92292df79a2d37` | AArch64, Unity 6000.3.19f1 IL2CPP, Nintendo SDK 22.2.5, NVN |

## Shaders

The update's full split found 11,643 shader keys. The targeted split scanned 11 of 102 RomFS files. `shader_map.tsv`, `shader_facts.tsv`, `shader_pairs.tsv`, and `pso_pairs.tsv` matched byte for byte. On the test build machine, the full split took 3.6 seconds and the targeted split took 4.6 seconds. The Vulkan pack contains 13,905 modules, all of which passed `spirv-val --target-env vulkan1.3`.

## Memory

The survey found a 16 MiB system resource and no heap allocation request in the main executable. The provisional profile uses a 5 GiB reservation and a 4.375 GiB alias region. The Turnip run completed without exhausting either region.

On the release list from 0.1.10 (`release/release-titles.txt`, so in the default APK), with no readiness row. <!-- PEANUTS: on the 0.1.10 release list -->

## Open

- The opening-stage artifact on Qualcomm's system driver.
- Both drivers log the unimplemented `nvnTextureViewCompare`; the Turnip run continued through the tested scenes.
- Absolute rhythm timing, later songs, co-op, the base build and other devices.
