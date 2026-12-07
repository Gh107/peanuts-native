<!-- PEANUTS: new profile, provisional -->
# PICROSS S+ (`0100D7B01AE58000`)

Update 1.0.1 (`v65536`), SDK 16.2.0. **Unity 2021.3** (IL2CPP), rendering with **NVN**, 64-bit. Modules `main`, `subsdk0` and `sdk`. It shares its `sdk` build (`3053b229…`) with PICROSS S NAMCO LEGENDARY edition, the other Unity 2021.3 PICROSS S game; the older PICROSS S games are Unity 2019.4 on SDK 13.

## Status

**Provisional; it plays with the app's default settings.** A development build of `dev` (`52d36eb0`) with this profile prepared the game on the phone and played it from the library through the title and menus into puzzles, on Turnip 27.0.0-R2 and on the system driver, the replay worker on. A script solved puzzles of the first collection (e Picross): Picross 5x5, 10x10 and 15x15 and Mega Picross 5x5. Two runs per driver; none has a crash, a lost device or a stuck GPU wait in its log:

| Driver | Run | Puzzles | Frame rate (SurfaceFlinger) | Frame time p50 / slowest window's p95 | Longest frame | PSS peak |
|---|---|---|---|---|---|---|
| Turnip 27.0.0-R2 | 10.6 min | 15 | 59.6 fps (lowest 10 s sample 54.4) | 16.8 / 26.4 ms | 308 ms | 1,430 MiB |
| System | 10.7 min | 15 | 59.6 fps (52.9) | 16.8 / 26.7 ms | 310 ms | 1,427 MiB |
| Turnip 27.0.0-R2 | 31.1 min, fresh pipeline cache | 43 | 59.7 fps (52.9) | 16.8 / 25.4 ms | 307 ms | 1,470 MiB |
| System | 31.1 min, fresh pipeline cache | 43 | 59.7 fps (53.6) | 16.8 / 28.4 ms | 311 ms | 1,484 MiB |

Frame times are the log's 300-frame windows, PSS `dumpsys meminfo` every minute. The long frames (100 to 310 ms) come when a puzzle opens or closes: the game's main thread works for up to 285 ms of CPU while its render thread waits on it (`guest waits … condvar, ended by 0x1001 'main thread'`), with no pipeline built and no GPU wait. Audio: 2 underruns (35 ms) in the first 2,000 callbacks of each run, none after. The puzzle timer keeps real time (150 s on the clock over 150 s of the recording).

The replay worker hang of [#1044](https://github.com/igawa6/peanuts-native/issues/1044) (the first frames, then a blue or black screen with sound) does not show on this build: every run above has the worker on (`[vk] replay worker: submissions and presents are replayed on their own thread`). The run that hung was a build of late November; this build with the profile's first memory rows put back (the 13 GB block) runs too, so those rows were not the cause.

## Tested on

- AYN Thor MAX: Snapdragon 8 Gen 2 (Adreno 740), 16 GB, Android 13.
- Turnip 27.0.0-R2 (Mesa 27.0.0-devel `2648b2059f`), picked through `DM_VK_DRIVER` in `env-0100D7B01AE58000.txt`.
- Qualcomm's own driver (system): Vulkan 1.3.128, compiler E031.41.03.47, driver build 69e13475cb of 12/27/23.
- The app's default settings (frame rate cap 60, upscaler SGSR1).

## Frame rate

Game owned. The host logs `present cap 60 fps not applied`: this `main` has neither a frame step nor an engine frame limit the host writes, so the game keeps its own present interval. It presents at 60 fps and its puzzle timer keeps real time, so no cap is offered.

## Builds

1.0.1, `v65536`; Build IDs in `game.tsv`.

## Found on this game

- **Memory.** The NPDM declares a 39-bit address space (`address_space 39`): the Switch's 64 GB alias region holds Unity's reservations. The game's mapped part of the alias region passes 4.375 GB (the 5 GB block's own alias region) in the first minute and reaches +4.75 GB in the 31-minute runs.

## Open

- Only the first collection was played; the DLC packs (Picross e2 to e9) and Clip Picross were not.
- Other phones were not tried.
