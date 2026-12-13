<!-- PEANUTS: a Peanuts Native profile and note (Banana Native has none for this title). -->
# Dispatch (`01008BA02525A000`)

Update `1.0.19657` (`v720896`), SDK 20.5.15. Unreal Engine 4 on NVN (`FMallocBinned3`). Modules `main` (`ddf60d47bee8a51be9cf615b658196c3`), `subsdk0` (`3904a8dee6801472d56bd4921378df27`), and `sdk` (`190030518b5d64e5d87b84bc54661af9`).

## Shaders

5,477 shaders (`695` compute, `4,102` pixel, `672` vertex, `8` geometry) decoded from the encrypted Unreal `.pak` archives (`ShaderArchive-Global-` and `ShaderArchive-Dispatch_Chunk0-`) and `main`.

## Android

### Status

Playable at a 30 fps cap set by hand (`DM_FPS_TARGET=30`; the profile sets no cap, so the launcher's 60 is untested) on Turnip across Chapters 1 and 2 (`~2 h 4 min` / `215,379` frames total tested). The game natively requests `60 Hz` (`present interval = 1`), patched to `2` vsyncs by `DM_FPS_TARGET=30`, so in-game runs stay capped at `~29.1–29.5 fps` (with startup/pre-gameplay menus dipping to `~18–22 fps`, and briefly `8–15 fps` on heavy loads).

### Tested on

- **Device:** OnePlus Pad 2 (`OPD2403`, Snapdragon 8 Gen 3, Adreno 750, 12GB RAM 256 storage, Android 16 / SDK 36), `peanuts-native-0.1.9-dev` test APK (`dev.nxnative.android.peanutstest`), `DM_FPS_TARGET=30`, `DM_VK_PSO_ASYNC=2`, `DM_VK_NDSR=4` (`sgsr1`).
- **Turnip (`Turnip Adreno Driver T30 (@Mr_Purple_666)`, `26.3.0-T30-1.4.359` / `PurpleVK 26.3.0-devel`, Vulkan `1.4.359`) — `~2 h 4 min` total (`215,379` frames):**
  - **Chapter 1 (`~54.5 min`, `94,647` frames):** `29.2 fps` median (`34.1 ms` median, slowest load `2,314.8 ms`), `2,132 MiB` peak footprint, `299` graphics + `20` compute (`0` failed), `21` save commits.
  - **Chapter 2 Run 1, cold cache (`~21.9 min`, `37,966` frames):** `29.2 fps` median (`34.3 ms` median, slowest `1,902.6 ms`), `2,499 MiB` peak, `316` graphics + `17` compute (`0` failed), `0` audio underruns, `14` save commits. Starting the hacking minigame around `21 min` from a wiped cache triggered a pipeline burst (`2,155` draws skipped), causing a washed-out white screen glitch.
  - **Chapter 2 Run 2, warm cache (`~47.8 min`, `82,766` frames):** Reopening prewarmed `179/179` keys in `0.0 s` and resolved the white glitch; `29.1 fps` median (`34.3 ms` median, slowest `1,754.3 ms`), `2,572 MiB` peak, `393` graphics + `17` compute (`0` failed), `0` audio underruns, `14` save commits.
- **Qualcomm `886.6` (`E031.52.01.00`, Vulkan `1.3.295`):** Boots and runs at `~29 fps` (`144` graphics + `17` compute pipelines, `0` failed, `2` save commits), but leaks CPU memory maps (`kept after vkUnmapMemory` climbed `423 -> 1,005`), driving footprint from `4,236 MiB` to `6,783 MiB` (`6.8 GB`). Around frames `6,200–6,429`, major page faults hit `33,770` and FPS dropped to `4.0–6.5 fps` before Android killed the app for out-of-memory.
- **Qualcomm stock system driver (`E031.45.02.26`, Vulkan `1.3.128`):** Crashed with `SIGSEGV` (`signal 11`, `fault addr 0x48`) in `libllvm-qgl` at `+0x463ed4` (`CreateQGLCShader`), including with `DM_VK_CS_LANE=0` and `DM_VK_PSO_ASYNC=0`.

## Builds

- `v720896` (`1.0.19657`): `main=ddf60d47bee8a51be9cf615b658196c3`

On the release list from 0.1.10 (`release/release-titles.txt`, so in the default APK), with no readiness row. <!-- PEANUTS: on the 0.1.10 release list -->

## Open

- Qualcomm stock system driver (`E031.45.02.26`) crashes in `libllvm-qgl` at `+0x463ed4`; Qualcomm `886.6` (`E031.52.01.00`) boots and runs at `~29 fps` but leaks CPU memory maps until OOM (use Turnip).
- 60 fps cap and >30 fps game speed are not tested yet (all runs used `DM_FPS_TARGET=30`).
- Base game (`v0`) without `v720896` is not tested; memory keys are the survey's Unreal defaults.
