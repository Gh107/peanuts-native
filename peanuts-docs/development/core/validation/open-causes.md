# What Holds Players Back: Causes in the Tester Logs

77 runtime logs of tester phones (76 starts, one log exists in two states), read on 2026-12-24 against `a3abada066`. The
oldest is of the app `0.1.5`, the newest of the test build `8ac91b802f`. `a3abada066` has 745 commits since `core-0.1.6`
and had not run on a tester's phone by then. "In" means the commit is an ancestor of `a3abada066`. The reports have their rows in
[tester-reports.md](tester-reports.md).

## Open

In the order of what it costs a player.

| # | Cause | Logs | Evidence | State in `a3abada066` |
|---|---|---|---|---|
| 1 | Many new textures at once stop the game on Mali. In *Xenoblade Chronicles 2* `93 %` of it is the conversion to ASTC on the recording thread, the image itself `0.06 ms` | uploads of more than `40 ms` in one frame in 15 of 17 logs of the Immortalis-G925 | *Trails in the Sky 2nd Chapter* (`830f8c998b`): "a part ran 469.9 ms", and three frames later the game waits `487 ms` for the GPU. That line counts the game's own draws and dispatches, not the uploads, so it does not show the conversion to ASTC. In two runs 26 frames with `120 ms` or more of GPU time, 23 of them beside new textures. In all four logs of the game much of it is textures it already has and writes again. Uploads mostly run at `115` to `480 MB/s`, on Adreno at `550` to `4,700`. 2026-12-29, *Pokémon Legends: Z-A* on a Mali-G720 (`core-0.1.7`): frames of `1,378`, `619` and `500 ms` with `165`, `114` and `52 MB` of first uploads. 2026-12-30, *Xenoblade Chronicles 2* on the G925 (`core-0.1.7`): 30 fps standing still, `9-24` moving, with `110-240` new images a frame of which the recording thread spends `33-84 ms` on the first content, and `23,510` of `60,072` uploads are of textures whose memory changed | open: one batch encodes at most `16,384` blocks (`upload/encoded.rs`); no limit for all batches of a frame was found. On the RG406V the recording thread waits for the GPU while it uploads: `1.24` of `1.51 s` in the longest frame of *Mario vs. Donkey Kong*, `0.97` of `1.43 s` in *Super Mario Odyssey*. The upload threads on the CPU convert textures now, which the G925 ran on 2026-12-30. Since that day, not run yet: they convert beside the recording, converted blocks are kept for the next time, and textures nothing draws are not uploaded again ([rendering.md](../../../reference/rendering.md#many-new-bcn-textures-in-one-frame-android-gpus-without-bcn)) |
| 2 | Giving memory pools back and placing them again: every page that is not zero is copied, and that is often not the larger part of it | more than `1 s` in 16 logs, all drivers | *Shin Megami Tensei V* (`core-0.1.6`, Mali-G720): `1,952` give-backs with `10.0 s` of copying and `2,048` placements with `12.8 s` in nine minutes, `203` frames with more than `20 ms` of it. *DRAGON QUEST XI S* on Adreno 735: `2.7 s` of copying in `13.0 s` of give-backs in slow frames | open; reading `/proc/self/maps` became cheaper, and the newer logs are of other games |
| 3 | Arm's shader compiler crashes (`SIGSEGV 0x18`, `cmpbe_v2_compile_multiple_shaders`) | 10: *Luigi's Mansion 3*, *Digimon Story Time Stranger*, *Monster Hunter Rise*, *NBA 2K26* | `libGLES_mali.so+0x1f81580` on the G925, `+0x1f62680` on the G720. Every crashed run of `core-0.1.7` compiled one at a time (`b7610bb4bc`), two of them on 2026-12-30 also with a single prewarm thread, which did not help: it is no race. In *NBA 2K26* the crash follows the careful version of the pipeline that crashed before, so that one most likely crashes as well | `b4906c7c02` (a careful pipeline at the next start) is in, not run on either GPU: *NBA 2K26*'s second start took another driver file with the same compiler and did not find the record. What crashes inside the phone's library is one list for both since ([NBA 2K26](../features/poco-g720-resilience-guards.md#nba-2k26-on-the-mali-g720-mc7-2026-12-30)) Since 2026-12-30 a crash inside the compile call ends that call and not the game (`crates/rt-pso/src/contain.rs`). On an RG406V with Arm's r40p0, where the crash does not happen by itself, six provoked crashes in the driver were contained in one run of *Mario Kart 8 Deluxe*, and the race went on with a whole picture (`20261230-131421-1556068-lab-contain`). Not run on r49 yet |
| 4 | Pipelines come late, and what they draw is missing meanwhile | a wait of more than `10 s` in 8 logs | *Tears of the Kingdom* on Adreno 825 (`8ac91b802f`): 509 of 723 made, the longest wait `28.3 s`. *Breath of the Wild* with RADV: `193 s` | open |
| 5 | Nearly every pass loads its colour targets whole | `dont_care=0` for colour loads in all 39 logs with the line | loaded for a frame: *Breath of the Wild* on Adreno 730 `600 MB`, *Kirby and the Forgotten Land* `168` to `443 MB`, *Trails* `183 MB`. The line counts whole targets, not measured bandwidth | open: these games cover their targets with a full-screen draw, which only rule L6 sees, and L6 is off by default. L8 is on and finds nothing to drop for colour but in *Legends: Z-A* |
| 6 | Recording and GPU run one after the other, and recording is expensive | 827 of 1,149 windows below their target | *Trails* on the G925: other records `14` of `19 ms`; 2026-12-26 *Breath of the Wild* A/B on Adreno 730 (`23013PC75G`, `a3abada0663f` vs `0.2.3`): `other records` `4.0` vs `0.2 ms` (`2.33 ms` state + `0.96 ms` look-ahead), `draw path` `3.60` vs `3.25 us`, `texture prepare` `0.8` vs `0.5 ms`; 2026-12-29 *Tears of the Kingdom* on a Mali-G720 with `core-0.1.7`: `28-35 ms` of recording for `3,420-4,010` draws, `17-20 fps` | `be9fe55c13` is in and holds on a Mali-G720: *Shin Megami Tensei V* with `1,000-1,400` draws went from `33.3` to `9.8 ms` of other records and from `21` to `34.8 fps` (`core-0.1.7`, 2026-12-29); `516304faba`, `a786222b32` and `bef9ee8e66` landed after `a3abada0663f` and should remove most of the `other records` cost (not yet re-run on `23013PC75G`) |
| 7 | The phone lowers the CPU clock, Android reports thermal status 0 | 6 | *Tears of the Kingdom*: "throttle red: thermal status 0", `1,824` of `3,014 MHz` | open: the controller sees only Android's status. The GPU falls too: *Breath of the Wild* on a Thor (`221930`) at `220` of `680 MHz` with the CPU caps open, and a steady `29.7 fps` at `475 MHz` once they were lower (`223831`) |
| 8 | The game waits for a fence although GPU and recording are short | 1 | *Pokémon Legends: Arceus* on the G925 (`830f8c998b`): 36 waits of `60 ms` or more; 1 in the run on `core-0.1.6` | open, cause not known |
| 9 | Storage buffers are bound shorter than the game asked for | 14 | *Breath of the Wild*: `1,872` bytes bound with `1,536`, in every run with a picture, also on `0.2.2.1` | the mirror for virtual buffers (`9bf8951ced`, `f548e8bd68`) is in and should cover *Monster Hunter Rise*; *Breath of the Wild* and *Trails* still show the line in later builds. In *Breath of the Wild* every one of these buffers starts at `0xa00` in a page and is cut at the end of that page, on two devices (2026-12-30) |
| 10 | The ADPF session is not made, so nothing asks for CPU clocks | 13 | Adreno 730, API 35: "ADPF session of 1 threads not made" | open |
| 11 | A colour table that one draw fills loses its planes on Arm's driver: all that is not red, brown or green is black | 6 reports: 3 of *Pokémon Violet* and 3 of *Legends: Z-A*, on the G925 and the G720 | the conformance scenario `tex.layers` on a Mali-G720 (r49p1, `core-0.1.7`): 24 of 32 planes wrong, though the driver says it has `shaderOutputLayer` | added on 2026-12-29: the geometry shader way for all of Arm's drivers. Confirmed on a Mali-G720 MC7 on 2026-12-30 (*Legends: Z-A*, `DM_VK_VS_LAYER=2` on `core-0.1.7`); the G925 is not run |
| 12 | *Mario Kart 8 Deluxe* loses the device at the start of a race on a Mali-G57 with a render scale of `0.75` | 13 of 146 own runs between 2026-12-25 and 2026-12-30 (7 of the 125 since 2026-12-26), none on Adreno | always one submission, since 2026-12-27 of `533` to `538` draws at frame `3,911` to `3,964`, a few frames after `res scale: down (pass mix)`, most of it `419bb0161467bd49` with `d361145f843afcc1` (`99` draws) and `d2a86f020c8f613e` with `b1056d0aa07d03c3` (`99`); its fence is not reached after `2.0 s`. Builds since 2026-12-25 have it, so it is older than the changes of 2026-12-30 | open. Not shown yet: whether it also happens at a scale of `1` (none in 11 runs), and which draw it is |

## Behind us

| Cause | Logs | Fix | How sure |
|---|---|---|---|
| The image cache limit collapses (`4,969` to `231 MiB`) | 12, up to `core-0.1.6` | `a6faae523a`, `8ccffafcb3` | seen on testers' phones: in all 15 later logs, of 11 games, the limit never falls below `2,101 MiB`. All of those phones have about 11 GB of memory or more. On a phone with `7.5 GB` it still falls, from `768` to `131 MiB` with `202 MiB` of images (*Borderlands 3*, `core-0.1.7`, 2026-12-30): there `780 MB` of memory are left, so it is real pressure and not the old fault |
| Crash while a descriptor is written (`0x100000001`) | 3 | the same two | *Arceus* ran 10 minutes without it on the G925. On the G720 with `core-0.1.7`, *Legends: Z-A* ran 169 s and *Tears of the Kingdom* 39 minutes without it; *Z-A* had crashed after about 25 s |
| Black textures in *Trails in the Sky 2nd Chapter* | 1 | `b11f79d3b0` | confirmed by the tester |
| Samsung's shader compiler crashes while shaders are prepared | 2 | `4bf5fb0337`, `9129835cc2` | not run |

All 7 GPU losses in these logs happened with PanVK, none with Arm's driver or Turnip. (On 2026-12-30 a Mali-G615 with Arm's r44p1 stalled for `2.2 s` in *Legends: Z-A* and did little work after it, the first such case.) Two more, with Qualcomm's driver, are in
the [Adreno](adreno.md#tester-reports) table.

## GPU families: what is missing

| Family | Best next step |
|---|---|
| Mali-G57 | the GPU loss of *Super Mario Odyssey* on the RG406V |
| Mali-G615 | a game log: there is none of `core-0.1.6` or later |
| Mali-G720 | `tex.layers` with the geometry shader way (cause 11), and a run of *Monster Hunter Rise* with a build that has `b4906c7c02` |
| Mali-G925 | causes 1 and 3, and a run of *Trails* with `be9fe55c13` |
| Adreno 6xx | memory: a phone had `201 MB` left |
| Adreno 7xx | cause 7, then the CPU time of a draw |
| Adreno 8xx with Turnip | cause 4 in *Zelda*, cause 5 in *Kirby* and *Persona 5 Royal* |
| Qualcomm's driver | the replay waits `6` to `7 ms` a frame for the encoder |
| Xclipse | cause 4: RADV needs `25 s` for some shaders |
| PowerVR | any game log: there are only conformance reports |

## How it was counted

A stutter is a frame longer than `60 ms` and than 2.2 times the frame time asked for; its cause is the largest entry of its
`[longframe]` line if that explains 35 % of it. Times of other threads run beside the frame, so the sums rank the causes and are
not time a fix would save. Runs of different testers show different scenes.
