# Outer Wilds (`01003DC0144B6000`)

Update 1.1.14 (v65536) over the base game, SDK 14.3.0 (the same `sdk` build as the Batman: Arkham games'). Mobius Digital's Unity 2019.4.40f1 (IL2CPP) with FMOD, on NVN. Modules `main`, `subsdk0` (NintendoSDK_movie) and `sdk`.

## Status

Draft. With one tool fix built locally (the colour grading LUT, #2141) it boots and plays on both drivers with the picture as on the Switch: the intro, the title, a new expedition, the campfire and walking around the village, at 30, 40 and 60 fps. On current `dev` the intro, the title and every scene come out grey with dark rings on Turnip ([Rendering](#rendering)).

## Tested on

- 2026-12-06 and 2026-12-07, Retroid Pocket G2 (Snapdragon G2 Gen 2, Adreno 735, Android 15, 8 GB), a test app built from `dev` (24425704) with this profile and the LUT fix below, Turnip T30 (26.3.0-T30-1.4.359) and the Qualcomm system driver (762.31), build ID `30daeef6…` in the log: no crash and, with this profile's memory rows, no `[RED]` line but the Android stubs of the Mac renderer's statistics.

## Builds

| Version | Display | `main` build ID | `subsdk0` build ID | `sdk` build ID |
|---|---|---|---|---|
| v65536 (update) | 1.1.14 | `30daeef64b06974ca04d63e78e587766` | `c781dd63daf0ddcdb9975da50a198f93` | `2aef2cffb104ee7c9e212fd2f4c731e9` |

## What it needs

| Setting | Where | Why |
|---|---|---|
| `address_space 39` | [`game.tsv`](game.tsv) | the NPDM declares the 39-bit address space (META +0xc, type 3): the Switch's 64 GB alias region ([Memory](#memory)) |
| `depth_mode zero` | `game.tsv` | the game calls `nvnDeviceSetDepthMode` with near = 0 (`[nvn] depth mode near=0`) |
| `fps_lock` rows for `vSyncCount` and `fixedDeltaTime` | `game.tsv` | the game steps physics, the player and the camera 30 times a second ([Frame rate](#frame-rate)) |
| `recommend any pso_async=off` | `game.tsv` | the LUT is drawn once; a skipped draw leaves it black for the session ([Rendering](#rendering)) |
| The LUT generator's lost constants (#2141) | the shader tools | Turnip draws the scene grey with dark rings ([Rendering](#rendering)) |

## Files and shaders

- RomFS: 320 files, 3.76 GB (`Data/StreamingAssets` 2.38 GB of asset bundles, the Unity data files, `Data/Managed`).
- `shader_split.py` on `dev`: 20,199 shaders (10,075 pixel, 10,102 vertex, 21 compute, 1 geometry): 20,188 from the Unity assets and bundles, 11 GLSLC outputs of Unity's player in `main`. `shader_files.tsv`: the 12 files that hold them. Full split 13.7 s, targeted split 4.3 s (x86-64 Linux, WSL2); the four tables of the two are the same, byte for byte, and the profile's.

## Memory

- **Resolved: a black menu, `texture object invalid while recording` and draws skipped for their index buffers.** `StandardAllocator` takes the 3.2 GB application pool as one address region at alias +0.06 GB, and Unity's own regions come after it: in the 4.38 GB alias region they reached +3.76 GB. A smaller pool does not help: with 1 GB and 2 GB the game crashed while loading (`MapPhysicalMemory` refused with the pool full, then a write to `NULL` in `Loading.PreloadManager`); it maps more than 2 GB. The NPDM declares the 39-bit address space, so `address_space 39` gives the alias region the Switch's 64 GB and the pool stays 3.2 GB: no red line since.
- The other memory keys are the survey's; the NPDM declares 16 MB of system resource.

## Rendering

- **Open: the scene grey with dark rings around bright stars (Turnip).** Unity Post Processing v1's `Hidden/Post FX/Lut Generator` (pixel shader `1336ea8a75a3b653`) builds the 1024 x 32 colour grading LUT. Its ACEScc conversion lost two half-precision subnormal constants (the threshold 2^-15 and 2^-16) when it was compiled for the Switch, so black takes `log2(0)`. Banana Native's translator restores the two constants for exactly this shader (its `unity_acescc_lut`, matched by the code's SHA-256 from the SPH); the code here is byte for byte that one. With that change built locally the intro is black with clean stars on Turnip. Not a profile matter: #2141. Making `log2(0)` return -inf in the translator instead did not change the picture.
- **Resolved by the profile: the whole picture black on Qualcomm's driver.** The LUT is drawn once at scene load; with background pipelines (`DM_VK_PSO_ASYNC`, the launcher's default) its draw was skipped while its pipeline was made on a cold cache, and the LUT stayed all zeros, alpha too (`DM_VK_IMG_DUMP=1024x32`, RGBA16F). With `DM_VK_PSO_ASYNC=0` the title draws right, so the profile recommends background pipelines off.

## Frame rate

- 30 fps on the Switch: the game's one quality level ("Switch") has `vSyncCount` 2, and the game sets `Time.fixedDeltaTime` to 1/30 at run time (the `TimeManager` in `globalgamemanagers` has 1/60), so physics, the player and the camera step 30 times a second: presenting at 60 alone looked like 30. Read live with `DM_CTL` `memdump`: `targetFrameRate` -1, `vSyncCount` 2, `fixedDeltaTime` 0.0333.
- The `fps_lock` rows keep both at the cap: Unity's managers are a table at `main+0x4c83608` (`GetManagerFromContext`, `main+0x5c6fb0`); `QualitySettings` is index 11 (levels at +0x30, 0xa8 bytes each, `vSyncCount` at +0x68; `set_vSyncCount` `main+0xe48d70`), `TimeManager` index 7 (`SetFixedDeltaTime` `main+0x643ce4` writes the step at +0x48 and +0x50 and its rate at +0x58). At the 60 cap the live values read `vSyncCount` 1, `fixedDeltaTime` 0.0167, rate 60.
- Measured on the Retroid Pocket G2 (Turnip T30): at 60, 16.67 ms median and p95 16.7 to 16.8 ms in play; at 30, 33.3 ms median. The player found the camera smooth and the game's speed right at 40 and 60 (physics steps in seconds, so the speed does not change with the cap). Entering play the game itself loads on its main thread: frames of up to 1 s at any cap (no GPU time, no new pipeline), then none.

## Open

- #2141; then the runs again on a build of `dev`.
- The runs the profile rules ask for: 10 minutes or more past the first scene on Turnip 27.0.0-R2 and on Qualcomm's driver, a 30-minute soak per driver with the memory sampled, frame times at 40.

On the release list from 0.2.0 (`release/release-titles.txt`, so in the default APK). <!-- PEANUTS: on the 0.2.0 release list -->
