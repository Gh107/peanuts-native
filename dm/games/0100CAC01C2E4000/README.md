# Mighty Morphin Power Rangers: Rita's Rewind

<!-- PEANUTS: Android profile and bring-up notes for Rita's Rewind. -->

## Status

Update 1.0.7 reached playable Story Mode on the current Android NVN renderer. Stock Qualcomm ran the opening, menus and combat training as the Red Ranger. Turnip R2 ran the opening, character selection and the first fight in Robo Rita's Palace, then reached the following dialogue. Both runs started with empty Vulkan pipeline caches.

The profile keeps Game owned pacing. The tested scenes ran at about 60 FPS. Alternate caps and absolute game speed have had no timing checks, so the profile offers only Game owned.

| Vulkan driver | Scene sampled after loading | Sample | Median | Slowest | Peak sampled PSS |
|---|---|---:|---:|---:|---:|
| Stock Qualcomm 512.676.53 | Combat training | 24.53 s | 16.68 ms | 16.69 ms | 1,927.2 MiB |
| Turnip 27.0.0-R2 | First fight and following dialogue | 24.52 s | 16.68 ms | 16.69 ms | 2,326.4 MiB |

Frame times are SurfaceFlinger present intervals for the game's surface. The windows exclude startup and level loading. Peak memory is the highest game-process `TOTAL PSS` from three `dumpsys meminfo` samples taken roughly 12 seconds apart in each window.

## Tested on

AYN Thor, Snapdragon 8 Gen 2, 12 GB RAM, Android 13. Stock Qualcomm Vulkan driver version `0x802a4035`. Turnip 27.0.0-R2 Mesa build `2648b2059f`. The tested host was based on `d55491d5ddfb`. Both runs produced pipeline keys and completed their samples without missing-shader or crash lines.

## Builds

| Version | Main NSO build ID | SDK |
|---|---|---|
| 1.0.7 (`v458752`) | `853cdb15aeb823f102f8a456570597aa` | Nintendo SDK 17.5.4 |

The profile loads `main`, `subsdk1` (NintendoSDK_movie), `subsdk2` (GLSLC), and `sdk`. The game imports EGL, and the tested scenes presented through NVN on the existing Android host.

## Shaders

The full file split scanned 589 RomFS files and found zero NVN shaders. A fresh boot with runtime capture produced 40 GLSLC outputs before player input. The split found 80 shader keys (40 vertex and 40 pixel), and all 86 Vulkan modules passed SPIR-V validation. The boot capture supplies the shader tables. Fast Prepare has no static shader files to target.

## Memory

The NPDM declares zero system resource memory. The default 64 MiB used-memory report led the SDK to request a `0xc9400000` heap. The host counted 82 MiB of loaded modules, so the heap request exceeded the application pool and the game aborted during startup at `main+0x7723f8`. Setting `mem_used 0x5200000` reports the measured module footprint and let the game complete startup with the original pool. The address-space split is the survey's estimate.

On the release list from 0.1.10 (`release/release-titles.txt`, so in the default APK), with no readiness row. <!-- PEANUTS: on the 0.1.10 release list -->

## Open

- Absolute gameplay speed and alternate caps.
- Later missions, Zord and Megazord combat, local co-op, online play, earlier game builds and other devices.
