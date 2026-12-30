<!-- new profile, provisional -->
# PICROSS S7 (`01009B2016104000`)
<!-- games table row: name=PICROSS S7 | sdk=12.3.6 | engine=Unity 2019.4.29f1 IL2CPP | comment=PEANUTS: Peanuts-only profile, provisional -->

Update 1.2.0 (`v131072`), SDK 12.3.6. **Unity 2019.4.29f1** (IL2CPP), rendering with **NVN**, 64-bit. Modules `main`, `subsdk0` and `sdk`. The other PICROSS S profiles share the engine and most of them the same `sdk` build (SDK 13.3.2, `357efc19…`).

## Status

**Provisional.** The profile was first made with nx2android's experimental port (its survey, `games/profile_guess.py` and `shader_split.py`); the shader tables were then written again by this tree's `shader_split.py`. A development build of the app with this profile prepared the game on the phone and ran it from its title screen through its menus into puzzles P001 and P002 (5×5), which were solved; the second puzzle's picture and time were then shown in the puzzle list. No crash in the log. The puzzle timer keeps real time: in the recorded run of PICROSS S it went 0, 9, 19, 29 s in 10 s steps of video, and in every game it read 00:00:14 at the same scripted point. Frame times over the run: median 16.8 ms (the panel's 59.6 Hz), the slowest 300-frame window's 95th percentile 24.4 ms, 0 frames dropped; the only longer frames (up to about 0.2 s) are while the game loads. Memory: footprint up to 946 MiB. It needs the `pdm` hook of #1064 (below).

## Tested on

- AYN Thor MAX: Snapdragon 8 Gen 2 (Adreno 740), 16 GB, Android 13.
- Qualcomm's own driver (system): Vulkan 1.3.128, compiler E031.41.03.47, driver build 69e13475cb of 12/27/23.
- The app's default settings: frame rate cap 60, upscaler SGSR1.

## Frame rate

Game owned. The host logs `present cap 60 fps not applied`: this `main` has neither a frame step nor an engine frame limit the host writes, so the game keeps its own present interval. It presents at 60 fps and its puzzle timer keeps real time (Status), so no cap is offered.

## Builds

| Module | Build ID |
|---|---|
| `main` | `528b2e6d6d8a5c448471b84d4d54836f` |
| `subsdk0` | `c21e6cdb086c7734345cb677057749f0` |
| `sdk` | `26dfae95ca29ae3c49dfd84d69f8b7fd` |

The display version is 1.2.0, `v131072`; the profile's `build`, `package` and `shader_versions` rows all say `v131072`.

## Shaders

- `shader_split.py` writes 543 rows into `shader_map.tsv` from the UnityFS data under `Data/` (`shader_groups /Data/=data`).
- `shader_files.tsv` from a full split with `DM_SPLIT_FILES`. A targeted split (`DM_SPLIT_TARGETED=1`) reads 20 of the 435 RomFS files and writes `shader_map.tsv`, `shader_facts.tsv`, `shader_pairs.tsv` and `pso_pairs.tsv` byte for byte as the full split does: on a PC 4 s full, 3 s targeted. On the phone, Prepare took the targeted split (`its tables are the profile's, byte for byte`) and the full check passed for every shader.

## Found on this game

- **Memory.** `mem_reserve 0x340000000` and `mem_alias 0x318000000`: 8 GB more alias region than the survey guessed. Without it the game's Unity allocator was refused (`AllocateAddressRegion` 0x1803) and it crashed before its first frame.
- **Play statistics.** At boot the game asks `nn::pdm::QueryApplicationPlayStatistics` (the overload without a user) about the earlier PICROSS S titles, for a bonus tied to their saves. The SDK's own call read a null pdm session (`SIGSEGV`, `QueryApplicationPlayStatistics+0xb4`); `crates/rt-horizon/src/host_os/offline.rs` now answers that every one was never played, so the bonus is never given.

On the release list from 0.1.10 (`release/release-titles.txt`, so in the default APK), with no readiness row. <!-- on the 0.1.10 release list -->

## Open

- Only the first two puzzles of the Picross mode were played; Mega Picross, Clip Picross and the later pages were not opened.
- Turnip and other phones were not tried.
