# One Piece Odyssey Deluxe Edition (`0100D9601A994000`)

<!-- PEANUTS: Peanuts-only profile (Banana Native has none for this title) -->

*One Piece Odyssey Deluxe Edition* (ILCA / Bandai Namco; Unreal Engine 4.25, project `Kizok`; SDK `15.3.0`, NVN, CRIWARE). It loads `main`, `subsdk0` (NintendoSDK movie) and `sdk`.

## Status

Provisional (2026-11-30). Packed on the PC from the base game (`v0`, display version `1.0.0`): all three modules rewritten, all 36,338 shaders translated and valid for `spirv-val`. On the release list from 0.1.10 (`release/release-titles.txt`, so in the default APK), with no readiness row. Runs on the AYN Thor (Turnip 27.0.0-R2, 2026-11-30): language and brightness prompts, the opening movie, title, new adventure, the opening cutscenes and free control on South Beach (walking, camera, map, the first episode event), 59.3 fps almost throughout (GPU busy p50 5-8 ms), AAudio 48 kHz with 2 underruns at the start only, the autosave written and resumed after a relaunch. Background pipelines stay on: the first run drew the opening scenes right, without the green first-run lighting seen on some other Unreal games. No battle was reached. A relaunch reads the pipeline cache and starts without a prepare. The profile offers frame rate caps from 20 to 120 fps (see [Frame rate](#frame-rate)). <!-- PEANUTS: on the 0.1.10 release list -->

## Frame rate

Unreal steps the game by the time that passed, so a cap changes the frame rate but not the game speed. The game's config caps it at 30 fps (`t.MaxFPS 30`, `rhi.SyncInterval 2`). The profile offers caps from 20 to 120 fps, 60 by default, 90 and 120 experimental: `fps_target 60` writes both by name, and three rows from the FPSLocker Warehouse config for 1.0.0 set `t.MaxFPS` to the cap, turn `r.VSync` off and set the frame-time budget. The Warehouse config has the `t.MaxFPS` and `r.VSync` addresses swapped; the rows here have them the right way round. On the Thor the three slots read as expected: `t.MaxFPS` held the cap, `r.VSync` went from 1 to 0 and the budget from 33.33 ms to 1000 / cap.

Measured on the AYN Thor (Snapdragon 8 Gen 2), Android 13, Turnip 27.0.0-R2, 2026-11-30, from Resume Adventure to a short walk on South Beach. Rendered fps: 20.0 at 20, 30.0 at 30, 39.5 at 40, 44.9 at 45, 59.3 at 60, 84-90 at 90, 85-119 at 120 (about 85-90 on the beach, GPU-bound). Game speed held at every cap: the walk ended at the same spot. The panel ran at 118.5 to 120 Hz, so 90 and 120 were shown.

## Builds

| Version | Display | `main` | `subsdk0` | `sdk` |
|---|---|---|---|---|
| `v0` | `1.0.0` | `28ed06f94d767478d154502084fc64b7` | `34577ede441d6dddaa1af845b7869356` | `d5a1029a57d8cd4fdf4eacad87b0cfd0` |

No update and no add-on content exist for this title.

## Shaders

The RomFS holds three Unreal paks of version 9 (`PakFile_Version_FrozenIndex`) with a frozen index (a memory image with UTF-16 names), read by `dm/gfx/tools/uepak.py` (`frozen_index`). The footer names the methods `Zlib` and `LZ5`. The shaders are in two shader code archives in `pakchunk0-Switch.pak` (11.1 GB, 280,366 files), stored uncompressed in the pak, each shader LZ4-compressed: `ShaderArchive-Global-GLSL_SWITCH.ushaderbytecode` (1,459 shaders) and `ShaderArchive-kizok-GLSL_SWITCH.ushaderbytecode` (35,675). The split finds 36,338 unique stage shaders: 25,509 pixel, 10,178 vertex, 581 compute and 70 geometry, with 10,178 variation pairs. No LZ5 decoder is needed for the shaders. `pakchunk1` and `pakchunk10` hold movie materials and sound. The Vulkan library is 367.7 MB (1,212.5 MB of SPIR-V before compression).

## Rewrite census

From the `v0` pack:

- `main`: 43,484 slot references, 95 spin gates; the Unreal allocator cut (FMallocBinned3) and the engine region found in `nninitStartup`.
- `subsdk0`: 10,209 slot references, 8 gates.
- `sdk`: the AddressRegionManager node-area cut (1 GB to 62 MB) and the 2 MB region alignment matched; 12,974 slot references, 110 gates.

## Memory

The survey's Unreal guess: a 64 GB alias region (`mem_reserve 0x1028000000`, `mem_alias 0x1000000000`), `app_pool 0xCD500000`, and the 80 MB system resource the NPDM declares. Checked on the AYN Thor: the address region takes 62 GB at alias +0.06 GB, the Unreal heap runs on a host malloc zone (up to 1 GB in use in the first area), footprint peak 3.5 GB, no refusal.

## Open

- Battles and later areas are not yet run on a device.
- Not tested: Qualcomm's system driver, a 10-minute session.
- Game owned runs uncapped with display pacing (`present_interval display`) rather than at the game's own rate: here 84-119 fps instead of 30.
- The game's engine codec is LZ5 2.0.1 (`LZ5_decompress_safe` in `main`). Cooked packages compressed with it are read by the game itself; the shader split does not need it.
