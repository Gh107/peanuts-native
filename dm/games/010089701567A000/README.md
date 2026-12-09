<!-- PEANUTS: new profile, provisional -->
# PICROSS S GENESIS & Master System edition (`010089701567A000`)

Update 1.1.0 (`v65536`), SDK 10.4.1. **Unity 2019.4.8f1** (IL2CPP), rendering with **NVN**, 64-bit. Modules `main`, `subsdk0` and `sdk`. The other PICROSS S profiles share the engine and most of them the same `sdk` build (SDK 13.3.2, `357efc19…`).

## Status

**Provisional; it plays with the app's default settings.** A development build of `dev` with this profile prepared the game on the phone and played it from the library through the title and menus into puzzles, on Turnip 27.0.0-R2 and on the system driver, the replay worker on. A script solved puzzles of each kind the game's first lists hold (Picross 5x5; Picross 10x10; Picross 15x15; Picross 20x15; Mega Picross 5x5; Mega Picross 10x10; Mega Picross 15x15), with the solutions read from the game's own puzzle data. One run per driver; none has a crash, a lost device or a stuck GPU wait in its log:

| Driver | Run | Puzzles | Frame rate (SurfaceFlinger) | Frame time p50 / slowest window's p95 | Longest frame | PSS peak |
|---|---|---|---|---|---|---|
| Turnip 27.0.0-R2 | 10.6 min | 9 | 59.6 fps (lowest 10 s sample 49.7) | 16.77 / 24.22 ms | 647 ms | 1,081 MiB |
| System | 10.5 min | 10 | 59.6 fps (lowest 10 s sample 49.1) | 16.77 / 21.93 ms | 621 ms | 1,074 MiB |

Frame times are the log's 300-frame windows, PSS `dumpsys meminfo` every minute. The long frames (13 and 13 over 100 ms) come when a puzzle opens or closes: the game's main thread works for up to 633 ms of CPU while its render thread waits on it (`guest waits … condvar, ended by 0x1001 'main thread'`), with no pipeline built and no GPU wait. They run longer than in the other PICROSS S profiles (up to 647 ms here, about 240 ms there), so a 10 s sample can fall to 49 fps; about half come right after the game writes its save. Audio: 3 and 2 underruns in the first 2,000 callbacks, 1 after. The puzzle timer keeps real time (20 s on the clock over 20 s of the recording, the clock showing whole seconds).

## Tested on

- AYN Thor MAX: Snapdragon 8 Gen 2 (Adreno 740), 16 GB, Android 13.
- Turnip 27.0.0-R2 (Mesa 27.0.0-devel `2648b2059f`), the game's GPU driver in its Game settings.
- Qualcomm's own driver (system): Vulkan 1.3.128, compiler E031.41.03.47, driver build 69e13475cb of 12/27/23, picked through `DM_VK_DRIVER` in `env-010089701567A000.txt`.
- The app's default settings (frame rate cap 60, upscaler SGSR1).

## Frame rate

Game owned. The host logs `present cap 60 fps not applied`: this `main` has neither a frame step nor an engine frame limit the host writes, so the game keeps its own present interval. It presents at 60 fps and its puzzle timer keeps real time (Status), so no cap is offered.

## Builds

1.1.0, `v65536`; Build IDs in `game.tsv`.

## Found on this game

- **Memory.** The NPDM declares a 39-bit address space (`address_space 39`): the Switch's 64 GB alias region holds Unity's reservations, and the profile keeps the 5 GB block the other 39-bit profiles use. The game's mapped part of the alias region reaches +3.25 GB in these runs.

On the release list from 0.1.10 (`peanuts/release-titles.txt`, so in the default APK), with no readiness row. <!-- PEANUTS: on the 0.1.10 release list -->

## Open

- **A start that hangs.** About 1 start in 10 never reaches its first frame and stays black on the app's "starting" line: at the start two of the game's threads take two of the host's locks, `LOG`'s `stderr` lock and `g_map_lock`, in opposite order, and each waits for the other (#2314). It is the host, not this profile: `dev` without `address_space` hangs as often. Stopping the game and starting it again plays.
- The later pages of each list and Color Picross and Clip Picross were not played.
- Other phones were not tried.
