# Bluey: The Videogame

<!-- PEANUTS: Android profile and bring-up notes for Bluey. -->

## Status

On the release list from 0.1.10 (`release/release-titles.txt`, so in the default APK), with no readiness row. <!-- PEANUTS: on the 0.1.10 release list -->

On Turnip, continued in the Heeler house and played for at least 13 minutes through the rest of Episode 1, including the monkey, spider and shelf pickups, both indoor and outdoor Keepy Uppy, and the nursery puzzle. The episode completed and unlocked Keepy Uppy in free play. On stock Qualcomm, Continue restored the completed episode. Free roam and the unlocked minigame ran for about 2 minutes 45 seconds through the results screen.

At Game owned pacing, three 10-second segments of the opening cutscene each took 10.00 s on the AYN Thor with Turnip 27.0.0-R2. The measurement matched the screen recording to frames in the 25-second source clip at 40 ms resolution. <!-- PEANUTS -->

From the same Heeler house checkpoint, a three-second left-stick input ended at the same spot at measured 30 and 60 FPS. Game owned already reached about 60 FPS in that room, and the cap comparison covers one route, so the profile offers only Game owned pacing. <!-- PEANUTS -->

The slowest frame times in the table come from gameplay captures and exclude startup loading. The full Turnip sample includes the transition to free play. Peak memory is the highest game-process `TOTAL PSS` from `dumpsys meminfo`, sampled about every 12 seconds (85 Turnip samples and 21 stock Qualcomm samples). <!-- PEANUTS -->

| Driver | Frames sampled | Median | Slowest | Peak sampled PSS |
|---|---:|---:|---:|---:|
| Turnip 27.0.0-R2, Episode 1 | 3,360 | 16.70 ms | 85.82 ms | |
| Turnip 27.0.0-R2, full run including the free-play transition | 3,696 | 16.70 ms | 257.77 ms | 3.61 GiB |
| Stock Qualcomm 512.676.53 | 336 | 16.78 ms | 23.40 ms | 2.91 GiB |

## Builds

| Version | Main NSO build ID | Engine and SDK |
|---|---|---|
| 1.0.13 (`v851968`) | `421b149333cb768405aaee0da422d12100000000000000000000000000000000` | AArch64, Unity 2022.3.62f2 IL2CPP, FMOD, Nintendo SDK 19.3.14, NVN |

The package version comes from the update's control data. The game's title screen displays `v1.0.10(65)C`.

## Shaders

The Unity and GLSLC readers found 4,470 shader keys in the update (2,193 vertex, 2,197 pixel, 79 compute and one geometry). The packed Vulkan library contains 5,453 modules, all of which passed `spirv-val --target-env vulkan1.3` when read back. The Turnip opening run reported no missing shader keys.

## Memory

The provisional 4.375 GiB alias region failed before character selection. Unity's startup allocator reserves 3.14 GiB. During the first-run update notices, Unity's `ALLOC_DEFAULT_THREAD` received a null pointer for a 16 MiB allocation and tried to write to `0xffffe0` at `main+0x6d8c1c`. The run had mapped about 1 GiB of the 3.21 GiB physical application pool. [Viewfinder](../0100F9D023176000/README.md#memory-and-frame-rate) uses a 16 GiB alias region for the same allocator failure. Bluey maps past +5.8 GiB during the opening with that layout. The profile retains the original stack, heap and physical pool sizes.

## Tested on

AYN Thor with Snapdragon 8 Gen 2, Adreno 740 and Android 13. The launcher reported 11.0 GiB of usable RAM. Both driver runs started with an empty pipeline cache and an empty prewarm list.

- **Turnip 27.0.0-R2** (Mesa 27.0.0-devel `2648b2059f`, Vulkan 1.4.367, driver ID 18, version `0x6863063`). The earlier opening run also confirmed non-silent stereo audio and reloaded the checkpoint after the first toy pickup.
- **Stock Qualcomm 512.676.53** (driver ID 8, version `0x802a4035`, build `69e13475cb`, Vulkan conformance 1.3.1.0). The earlier opening run also confirmed non-silent stereo audio and the second toy pickup autosave.

## Open

- Absolute gameplay speed against an in-game clock. Keepy Uppy shows lives and score. The timing result above covers the opening cutscene. <!-- PEANUTS -->
- Later episodes, local co-op, the standalone base build, other Android devices, macOS and iOS.
