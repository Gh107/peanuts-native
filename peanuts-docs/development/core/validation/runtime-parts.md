# Runtime parts in Rust: device and PC evidence (2026-12-16 to 2026-12-18)

Each part of the runtime that moved from C to Rust was checked before its default moved: a shadow beside the C decision,
compared, then A/B runs with one APK and only the switch changed. This page records those runs. Unless a row says otherwise,
the device is the `Anbernic RG406V` (`Unisoc T820`, `Mali-G57 MC4`, Mali's system driver `v1.r40p0-01eac0`, Vulkan
1.3.225, Android 13, 8 GiB). Runs use `scripts/device_smoke.py` over the `mali-core` routes: *Super Mario Bros. Wonder*
(`010015100B514000`, SMBW), *Super Mario Odyssey* (`0100000000010000`, SMO) and *Mario vs. Donkey Kong* (`0100B99019412000`,
MvDK). ABBA means the order A, B, B, A. A job ID is the queue job whose folder holds the report and the game logs. A build
is the commit the APK was built from; where that was a work branch, the row also names the commit that brought the change
to the main line, when there is one.

The AYN Thor (`QCS8550`, Adreno 740, Android 13) has results from two of these parts so far, the audio update rule's shadow
and the render graph's rule L2 over the frame corpus, and both used a Turnip build (`PurpleVK 26.3.0-devel`,
`git-62ac221a33`), not Qualcomm's system driver. Every other part whose switch-over needs evidence on Mali and on Adreno is
still waiting on the Adreno side.

## Shader module rewrites (`rt-pso`)

| Job | Build | Compared | Result |
|---|---|---|---|
| `20261217-144113-2113145-hal-spv-shadow` | `520ea88820` (main line `9b7ff8ca74`) | ABBA with a warm-up run, 110 s a run; A `DM_VK_SPV_RT=1` (the C rewrite is used, the Rust one made beside it and compared byte for byte, refusals included), B `DM_VK_SPV_RT=2` (Rust only) | **9,437 rewrites compared, 0 different** (SMO 2,107 / 2,099 / 2,109, SMBW 869 / 853 / 855, MvDK 203 / 171 / 171). With Rust only, no new kind of red line; SMBW 21.64 against 21.57 FPS, GPU p50 39.45 against 39.55 ms |

The device job covered five rewrites (`spec_freeze`, `dual_src`, `fout_comps`, `precise_depth`, `vin_retype`). Comparing them
byte for byte on the PC found three bugs in the C rewrites, fixed in C: the runtime dual-source module wrote `Component 1`
instead of `Index 1` (`30cf82e13a`), a check compared the Component decoration with 2 instead of 31 and never fired
(`08ba63b723`), and an image atomic through a rewritten uniform-buffer image chain pointed at a deleted ID (`c5cdf5ed22`).

## BCn textures

| Job | Build | Compared | Result |
|---|---|---|---|
| `20261217-144932-2115382-speicher-bcn-conformance` | conformance APK of `7ba8395e5f` | `testlab.py run --device --sim-mali --filter tex. --repeat 3` (software BCn forced) against `malistock-sim.json` | `tex.bcn_copy` 3/3, **max difference 0/255** over 7 checks; `tex.rgba_bcn` 3/3, BC1 max difference 0, BC1 to BC7 through the transcode; `tex.rt_linger` 3/3, RSS delta 0.00 MiB. 0 new failures, 0 regressions |
| `20261217-150858-2120673-speicher-bcn-route` | `4470605a2c` | AB, SMBW and MvDK; B `DM_VK_FORCE_BCN_FALLBACK=1` | the RG406V already decodes BCn in software by default, so both sides take the same path; no new red line, 0 copies dropped for a source outside placed guest memory |
| `20261217-153945-2129323-speicher-bcnmt-abba` | `6f51169480` (main line `23ada10864`) | ABBA, 70 s a run; B `DM_VK_UPLOAD_MT_BCN=1` (big BCn textures decoded on the upload helper threads) | **MvDK 44.27 to 47.52 FPS (+7.3 %), p99 61.93 to 50.34 ms (-19 %)**, p95 34.78 to 30.12 ms, both B runs above both A runs; SMBW 21.65 against 21.63 FPS (bound by the GPU); no new red line |
| `20261217-152328-2125368-speicher-corpus-bcnmt`, `20261217-160139-2136954-speicher-corpus-upplan` | `6f51169480`; the upload plan in `rt-texture` | the frame corpus (6 read-back frames of SMBW and MvDK), within one build: off, on, and on for every texture; then the plan in `rt-texture` against the old build | every replay exits 0 with the same digests; differences only in GPU time. Whether these frames hold big BCn uploads is not recorded |
| `20261218-084657-2545081-hal-za-bcn` (AYN Thor, Turnip) | A `core-ce37f4c7e3`, B `cecfb7906d` (the table on an older line; on the main line `e0c87bd964`) | *Pokémon Legends: Z-A* (`0100F43008C44000`), ABBA, both sides `DM_VK_FORCE_BCN_FALLBACK=1`; the reference is run 5 A of `20261218-075311-2527607-messung-za-bcn-thor`, where Adreno samples BCn itself | the eight portraits of the Appearance menu at 120 s: **1894 pixels off the hardware decode by more than 24/255 with the old two-subset partition table, 0 with the D3D11 one** (largest difference 234 against 12 and 18); crops of one portrait in the job folder; one A run fell behind its route (a harness fault), frame rates equal where measured |
| `20261218-094917-2566039-hal-mvdk-bcn2` (Anbernic RG406V, Mali-G57) | A `core-ce37f4c7e3`, B `26d3cd85d4` on `e0c87bd964` | MvDK, ABBA, both sides `DM_VK_RG_RULES=0 DM_VK_ADAPT=0` so only the table differs | 30.0 FPS on every run, GPU p50 22.6 to 22.9 ms (A) against 22.9 to 23.2 ms (B), no fault; the HUD shows no difference at 165 and 180 s |

The upload helpers decode BCn by default on Mali's system driver since `79c7354226`. The field reports the BCn copy fixes
are for (rainbow flicker and black textures, below) came from an Immortalis-G925 on r49p1 and a Mali-G710 on r54p3, which no
lab device has, and a third report that most likely has the same cause came from a Mali-G1-Ultra on r54p1 (below): the lab proof is the
simulated path on a G57, and none of those devices has run a build with the fixes yet.

## Render graph (`rt-rendergraph`)

`DM_VK_RG_SHADOW=1` plans each submission's passes beside the replay and compares every pass the replay ends with the plan.
Counts are per 500 submissions (per 2,000 where stated), B runs.

| Job | Build | SMBW | MvDK | SMO |
|---|---|---|---|---|
| `20261217-074545-1938685-passplanung-rgshadow32` | `0739f1224f` | 290 / 298 submissions uncertain; 406 / 390 pass ends matched, 0 missed, 0 extra | 1,409 / 1,412 matched (2,000: 6,638 / 6,644), 0 missed, 0 extra | 934 matched, 0 missed, 0 extra |
| `20261217-091043-1973719-passplanung-rguncertain` | `b88f5db1b5` | uncertain by reason: 277 / 276 a render condition, 13 / 13 a first program use | | |
| `20261217-100643-1999878-passplanung-rgcond` | `a4b48957fa` | render conditions decided from memory: **14 uncertain**; 2,000: **84,095 matched, 0 missed, 0 extra**, 4 with another end cause (image preparation) | 2,000: 6,519 / 6,612 matched, 0 missed, 0 extra | |
| `20261217-104922-2018516-passplanung-rgmdi` | `93c970ba85` | 13 uncertain, 10,144 / 10,148 matched, 1 or 2 with another end cause, 0 missed, 0 extra | 2,000: 6,607 / 6,639 matched, 0 missed, 0 extra | 934 matched, 0 missed, 0 extra |

The shadow costs 0.7 to 1.3 ms of replay CPU a frame on SMBW (21.65 against 20.9 FPS in `rgmdi`); it is off by default.
The first applied rule, L2 (clears folded into the pass begin, `DM_VK_RG_RULES=2`, `142133112d`), was run over the frame corpus
on both devices (`testlab.py corpus run --warm 3 --repeat 3`), old `DM_VK_RG_RULES=0` against new `DM_VK_RG_RULES=2`, both
with the shadow on: three processes, each replaying the frame three times; a process's GPU time is the median of its replays
after the first, the frame's the median over the processes. PASS: the new build exits 0 with the old build's digests; SAME:
it exits as the old build does with no more pixels off; a PASS whose new GPU spread is above 3 % becomes UNSTABLE.

| Job | Build | Frames | Result |
|---|---|---|---|
| `20261218-061553-2495446-messung-corpus-mali-r3` | `b8de2ca6dd` (main line `5f58ca1130`) | RG406V, 9 frames of MvDK and SMBW | every replay exits 0 and 3 of 3 processes match with 0 pixels off on every frame, under both rules. 2 PASS, 7 UNSTABLE on GPU spread (5.3 to 44.8 %); the old rule spreads as much (2.2 to 41.6 %), so the G57 does not hold 3 % with three processes and its times decide nothing here |
| `20261218-061553-2495429-messung-corpus-thor-r3` | `2153a8977b` (main line `2aa454bdb7`), Turnip from the test app | Thor, 12 gameplay frames of SMO and *Mario Kart 8 Deluxe* (`0100152000022000`, MK8D) | **11 PASS, 1 SAME**; every frame 3 of 3 processes on one digest except `mk8d-b`; GPU medians 4.6 to 6.8 ms, new within 0.1 ms of old on every frame, new spread 0.2 to 1.2 % |

`mk8d-b` (MK8D frame 5,820) draws two different frames over its replays under both rules, 8 pixels apart, so the judge skips
its digest gate and gives SAME; it stays in the corpus, marked `nondeterministic` in `corpus-thor.tsv`. Earlier Thor runs with
two processes (`20261218-050748-2475165-messung-corpus-thor-turnip` on 4 frames,
`20261218-060038-2489454-messung-corpus-thor-turnip` on 12) gave the same digests. A run before them on Qualcomm's system
driver (`20261218-045535-2471661-messung-corpus-thor`) matched no replay (0 of 8 fresh replays a rule): the replayer runs as
the shell user, which cannot read the test app's driver folder, so it timed the system driver against Turnip captures. Since
`028c0391bc` a corpus variant pushes every library beside `libnxhost.so` and is refused when it names a driver without what
loads it; the Thor variant names a copy of the driver under `/data/local/tmp/testlab-drivers`.

On the G57 the corpus is read for exits and digests; its spread verdicts decide nothing there, and the timing claim for Mali
comes from the live ABBA runs (FPS, GPU p50 and p95). The spread most likely comes from the GPU clock.
`20261218-075020-2526217-messung-clk-probe` replayed four Mali frames in six fresh processes each with the Mali counters every
100 ms: each timed replay shows as its own burst of active GPU cycles (it also holds about 120 ms of applying the captured
state), and those bursts hold the same work in every process while the replay's time does not. `mvdk-level-a` 28.2 to 29.2
million cycles for 14.04 to 24.63 ms, in one process 28.5 then 29.2 million for 24.63 then 17.32 ms; `wonder-title` 39.6 to
40.8 million, `wonder-course-b` 98.1 to 99.7 million. The same cycles in more time also fit idle gaps inside the timed span;
the clock itself is closed to the shell user on this device (every node under `/sys/class/devfreq`, `23140000.gpu` included).
On the Thor the same probe (`20261218-075631-2528478-messung-clk-probe-thor`, four frames, 24 processes) read the KGSL clock
about every 70 ms: 401 MHz outside three ramps to 680 MHz (back down within 0.9 to 2.2 s), which fell while a process was
loading or between processes, and every frame's process medians within 1.3 %. The 14 to 16 % outliers of the earlier Thor runs
(3 processes of about 120) did not recur in these 24, so the Thor keeps the 3 % rule with three processes, with an outlier now
and then still possible.

## Where the replay's CPU time goes

| Job | Compared | Result |
|---|---|---|
| `20261217-152151-2124889-s1` | AB with one APK, `device_smoke.py --simpleperf` over the route window | SMBW: the replay threads are 17.6 to 18.1 % of the app's CPU; inside them `vka_draw.c` is 18.0 to 18.6 %, Mali's driver 28.4 to 30.4 %, `memcpy` / `memset` 15.5 to 16.0 %; the driver's own backend thread is 19.3 to 19.5 % of the app |

The draw output is about 3 % of the app's CPU, so it stays in C for now; the time to win is in fewer state changes,
descriptor updates and barriers, which the render graph and the pipeline parts take on.

## Audio and scheduling (`rt-scheduler`)

| Job | Build | Compared | Result |
|---|---|---|---|
| `20261217-163208-2150061-feldtests-sched-shadow` | `638ffb294c` | AB; B `DM_AUDREN_WAIT=0` (forced catch-up renders); the Rust update rule beside the C one | **0 different first steps** in every run (SMO 24,576 / 16,384 updates, SMBW 8,192 / 8,192, MvDK 32,768 / 32,768) |
| `20261217-193958-2263817-feldtests-sched-shadow-thor` | `8cdc303263` | the same on the AYN Thor (Turnip, see above), ABAB, SMO and MK8D; the job hit its 40-minute limit before the third and fourth MK8D runs | **0 different first steps** in every run (SMO 8,192 / 16,384 / 106,496 updates, the first SMO run died at frame 0 and counted none; MK8D 8,192 / 16,384); 59.4 to 59.8 FPS |
| `20261217-081630-1948570-feldtests-audio-boost` | `a3b634554a` (main line `65cc238272`) | ABBA SMBW with six busy loops on the cores; B `DM_AUDREN_BOOST=1` | 12.45 against 12.57 FPS; underruns per 6,000 callbacks A 14, B 14 and 16. SMBW has almost no catch-up renders, so this shows no harm, not the gain for *Dragon Quest XI S*; the switch stays off |

Together the two devices compared **278,528 updates with 0 different first steps** (RG406V 122,880, Thor 155,648). The
shadow compares the first step of each update only. The switch-over, in which the Rust rule decides and the C copy goes, is
not on the main line yet; it also changes a later step of the Rust rule to match C (after a wait for room, with the queue
already played, render the catch-up at once instead of waiting again), which has a host test and no device run.
`DM_AUDIO_CONCEAL` (`ae64f5be0d`) has host tests only.

## Memory (`rt-memory`)

| Job | Build | Compared | Result |
|---|---|---|---|
| `20261216-235556-1855111-mali-perf` | `85057a153b` | conformance with `DM_VK_AHB_ALIAS` off and on, against `malistock.json` | 12/12 both ways; with the switch on the startup probe logs `coherent both ways`, memory `ExportedAlias`; `perf.soak` 41.3 FPS, CPU 11.88 ms |
| `20261216-235557-1855133-mali-perf` | `85057a153b` | ABBA, `DM_VK_AHB_ALIAS` 0 against 1, hardware counters on | MvDK replay CPU **4.05 to 2.05 ms a frame**, the shadow copies gone, 43.49 against 43.24 FPS (paced), GPU 6.3 against 6.4 ms; SMBW 21.22 to 21.6 FPS, replay 11.75 to 11.55 ms |
| `20261217-083655-1956711-speicher` | conformance APK of `b22f0b9d63` (guest memory over AHardwareBuffers on by default) | `testlab.py run --device --repeat 3 --save-baseline` | 12/12 (9 PASS, 3 PASS-FALLBACK), memory `ExportedAlias`, `perf.soak` 40.96 FPS; saved as `malistock.json` |
| `20261217-103644-2012728-speicher` | `b2dc35d40f` | AB, 48 MiB texture cache; B `DM_VK_MEM_SHADOW=1` | SMBW 0 differences (2,269 views, 1,438,928 uses, 455 releases, all destroyed, 1,285 eviction orders); MvDK 0 |
| `20261217-113210-2034580-speicher` | `e90e872466` (main line `7073f8c98b`) | ABBA, 48 MiB; B `DM_VK_MEM_LIFETIME=1` (the table decides) | **0 differences** in every B run; SMBW 21.56 against 21.15 FPS, replay 11.73 against 11.8 ms; RSS drift +28 / +74 against +116 / +161 MiB |
| `20261217-120729-2051446-speicher` | same | ABBA SMBW with `DM_VK_MEMLOG=64,img=10`, to explain that drift | drift off +9.6 / +49.2, on -27.6 / +121.8 MiB, no pattern; the replay's memory at the end within its working set; 0 differences; no leak |
| `20261217-134957-2087834-speicher-corpus-prune`, `20261217-140608-2096202-speicher-corpus-tex`, `20261217-171721-2178141-speicher-corpus-holes` | the prune plan, the format plan (`rt-texture`) and the guest map in Rust | the frame corpus, old build against new; the guest map run used a work-branch build, since on the main line (`004da2b62d`) the C side does not call the table yet | the same exits and digests as the old build on all six frames (two SMBW course frames are not deterministic in the old build either) |
| `20261217-174410-2213797-speicher-holes-route` | A `79c7354226`, B a work-branch build `f4e1fe4afd` with the guest map's gaps in Rust | AB, 190 s a run, the three routes | 0 copies from outside placed guest memory and 0 buffers given back inside it, on both sides; the same red lines per game (SMO 9, SMBW 3, MvDK 2), none of a new kind; SMBW 21.66 against 21.83 FPS. MvDK 29.03 against 24.35 FPS from one run each: to be repeated. SMO hung on both sides (below) |
| `20261218-001945-2384763-speicher-thor-blind-eager` | `b6b69f2541` | AYN Thor (Turnip, see above), AB with a warm-up run, 115 s a run, SMO and MK8D; both sides `DM_VK_FORCE_NO_VSTORES=1` (the texture pool read as on a device without vertex stage stores) and `DM_VK_MEMLOG=64,img=10`; B `DM_VK_EAGER_TEX=1` | no new kind of red line; SMO 59.85 against 59.86 FPS, 2.55 against 2.36 W, peak RSS 2,930 against 2,999 MiB; MK8D 59.84 against 59.88 FPS, 3.63 against 3.90 W, peak RSS 2,496 against 2,539 MiB. The report's REGRESSION comes from the RSS drift rule (SMO: the baseline fell by 154 MiB, B by 22) and from MK8D's screenshots: B was ahead on the route the whole run (one menu ahead at 30 s; at 60 s the baseline still on the loading screen, B at the start of the first race), so MK8D's numbers compare offset windows. One run each way; both warm-up runs were stopped when the route fell behind |

Guest memory over AHardwareBuffers is on by default on Mali's system driver since `4774c8fc9a`, the lifetime table since
`a86652143f`.

Those two SMBW course frames (`wonder-course-a` and `-b`) are drawn wrong with the 48 MiB texture cache
(`DM_VK_IMG_LIMIT_MB=48`) in `20261217-134957-2087834-speicher-corpus-prune`, by every variant including the old build the
job compares against (labelled `core-b22f` in the job): 243,219 to 249,881 pixels differ from the reference, the replays
differ from each other, and GPU time is 78 to 88 ms instead of 36 to 47 ms. Without the limit the same frames differ by 0
pixels in every variant. So this is an old fault under a small cache, not one the prune plan brought; it comes from the
replay. In `20261218-002010-2385056-speicher-corpus-limit48` (RG406V, four processes a frame) `core-638ffb294c` with the 48
MiB limit drew `wonder-course-a`, `-b`, `-c` and `mvdk-level-b` right in the first replay of each process and wrong in every
later one, 121,262 to 244,969 pixels off, GPU 82.7 to 85.8 ms against 34.5 to 45.2 ms without the limit. A work build that
keeps every image the replay fills from the capture as the GPU's (`speicher-exp-fillpin`) matched all 9 frames 4 of 4 times
with 0 pixels off, with the limit and without it; on those four frames GPU 35.7 to 48.1 ms, within the old build's own spread
without the limit. The replay had left the filled images whose content was not the GPU's to the cache, which evicted them
under the limit (165 images, 154 MiB on `wonder-course-a`) and made them again from the pools' bytes, not the captured
pixels; the replay now keeps every image it fills as the GPU's (`fill_tex` in `rt-vk-backend diag/host/frame_replay.rs`, `0671a85270`). That costs the
replay three things the live run does with such images: a limit run no longer evicts them, a GPU write into their storage no
longer uploads them again, and a buffer copy into them is no longer mirrored into their storage. No corpus frame takes the
last two paths; a frame that does would differ from its live frame, and its replay should exit 1. Such images also count as
GPU-written in the replay's memory lines. The live run is not affected: only the frame replayer fills images from a capture.

## Shader split and SPIR-V post-passes on the device

| Job | Build | What | Result |
|---|---|---|---|
| `20261217-130322-2072103-s1` | the `peanuts-pack` code `libpeanuts_pack.so` runs (main line `a3c6f49ff2`, `0e76f9203f`) | the Rust split run as the test app on a direct NSP folder (MvDK) and on a folder from an XCI (*Pokémon: Let's Go, Pikachu!*) | MvDK 58,665 shaders, 12,691 unique, 312 s; Pikachu 41,078 shaders, 11,160 unique, 856 s, 11 MiB peak memory for the ExeFS |
| `20261216-205340-1786131-spv-parity` and the PC harness | the post-passes with `392be4562a` | every module of three games' libraries through each step in C and in Rust | **57,954 modules, 0 differences** (SMBW 13,579 of them); before the fix 31,007 of 44,375 differed, all in `retype_outputs` |
| commit `65cbbafe4b` | the APK with the Rust post-passes | a full SMBW prepare (12,817 shaders, 13,669 modules) | the library equals the one the C and Python passes made on the same device byte for byte, apart from the chain field of its header |

Conformance on the RG406V stayed whole across the moves: 10/10 and 10/10 simulated with the Rust libraries mandatory
(`20261216-223502-1826075-s1-rust-libs`) and with environment reads denied by default (`20261217-000743-1859225-s1-env-deny`),
12/12 and 12/12 on `3f5a550b65` (`20261217-010301-1877926-s1-stack`).

## Super Mario Odyssey GPU hang on the G57

SMO stops with `VK_ERROR_DEVICE_LOST` in its loading frame (about frame 633) on Mali's system driver r40p0 in every run of
the 0.1.5 test build and later, up to the fix below. The device was never lost: the driver calls a wait that ran into its
timeout a lost device ([rendering.md](../../../reference/rendering.md#arms-mali-driver-calls-a-waits-timeout-a-lost-device)),
and the loading frame takes longer than the 500 ms the host waits at a time. The steps on the way there:

| Step | Job | Result |
|---|---|---|
| Regression | `20261217-072318-1930190-feldtests-smo-core014` | the 0.1.5 test build `7080434de5` hangs at frame 632; `core-0.1.4` (`fa192c38c8`) runs the route through (frame 3,238, 23.02 FPS) |
| Bisect | `20261217-083336-1955569-feldtests-smo-bisect-5849`, `20261217-083900-1957600-feldtests-smo-bisect-2f45`, `20261217-093859-1990270-feldtests-smo-bisect-d488` | `5849703ba0` bad; `2f45799e81` and `d488769694` good |
| Cause | `20261217-105104-2019091-feldtests-smo-depthoff-ab` | ABBA on `DM_VK_DEPTH_OFF_OP` (`4bf89ec216`): A, the depth compare op `ALWAYS` for a draw with depth testing off (since `36f0227525`), hangs 2/2; B, the game's own op as in 0.1.4, runs through 2/2. With the game's op the driver drops those draws, so B is wrong, cheap and not a fix |
| One draw | `20261217-110434-2024297-feldtests-smo-gprof-split` | every draw in its own pass still hangs, so the hang is inside one draw |
| The shader | `20261217-142721-2109483-feldtests-smo-skip-bff3` | skipping the pixel shader `bff359bda0d159d1` with the default op runs the route to frame 4,719 (21.46 FPS, wrong lighting); the shader is `alNoiseShader`, a 3D cellular noise bake with three nested 7x7x7 loops, 64 draws on a 32x32 target in the loading frame |
| Not the compiler's unrolling | `20261217-152744-2126636-hal-smo-unroll` | the same module with `DontUnroll` on its nine loops still hangs in all five runs |
| Fewer loop passes | `20261217-154251-2130678-hal-smo-once` | the loops starting at 1 instead of 7 (about 1/343 of the work) run through (frames 3,010 and 3,057); A hangs |
| One-pixel passes | `20261217-173330-2195113-hal-tile-probe` | ABBA on a diagnostic build (`e48e2070af`, its tile switch not committed); in B every draw of this shader is drawn as 1,024 tiles of one pixel, each in its own pass: both tiled runs still hang, as do both untiled runs, always in the loading frame's submission of 1,309 draws; recording it took 12.1 to 12.5 s instead of 0.23 s. The device has no `VK_EXT_device_fault`, so the driver gives no fault report |
| Buffer robustness | `20261224-001749-1015869-core-mess` | one run each on `a9afd8c2b1`: `DM_VK_ROBUST_BUFFER=1` hangs as `0` does, in the same submission of 1,310 draws |
| Other driver | `20261217-140924-2100617-feldtests-smo-panvk-ab` | on PanVK Mesa 27.0.0-devel no GPU hang in four runs; the loading frame takes 1.07 to 1.12 s of GPU time, one draw of this shader 7.2 ms; one run ended in a SIGABRT at frame 1,305 on a host thread, not a hang |

The engine can now learn what a driver build cannot take (`1e2f4c104c`, `DM_VK_ADAPT`, on by default since the runs below; `0` turns it off):
it remembers a crash in the startup prewarm, per GPU and driver build, and runs it a step lower at the next start (a stop
by the user is no crash: `pn_guard_stop`). The GPU-hang budget behind the same switch (`budget.rs`) has no caller yet.
Device runs: RG406V `20261217-185946-2250692-hal-guard` (a crash mark, one thread, three clean starts, back up), Thor
`20261218-030837-2439572-hal-thor-guard` (the file is opened and written on Adreno).

What the steps had in common was the frame's length, not the shader. Whatever made the frame shorter ran through (the draws
dropped, one round of each loop, the shader skipped), and every variant with the same work ended the game: three more loop
shapes (`20261220-183803-379279-smo-r40-probes-r3`: checked at the head, the inner loop unrolled, the unroll hint), tiles and
buffer robustness. In 70 logs of these runs the end came 0.50 s after the last commit 69 times and 0.51 s once, with 0.16 s
of recording as with 12.5 s: the timeout of the host's own wait. With `DM_VK_TL_POLL=1`, which reads the counter instead of
waiting, three of three runs got past that frame: two went through (`20261224-023104-1112714-core-mess`, frames 4,422 and
4,441, 39.5 and 39.8 FPS), one crashed at frame 1,300 in the game's own code (`20261224-024238-1120872-core-mess`). A
program without the replay showed the driver's answer (`20261224-025242-1130802-core-mess`).

## Field reports from other devices

Logs that testers sent of `core-0.1.5` (and one of an older core build), with what they showed. Each was read from the log; none of these devices is in the
lab. Every tester report, with its status, is in [tester-reports.md](tester-reports.md) and in the table of
its GPU family.

| Device and GPU | Driver | Symptom | Finding | Where it stands |
|---|---|---|---|---|
| Xiaomi `2506BPN68G`, Immortalis-G925 MC12 | r49p1 | *Luigi's Mansion 3* (1.4.0) crashes about 12 s after start, 4 of 4 starts, inside Mali's shader compiler, called from the startup prewarm | the driver crashes on a pipeline the prewarm makes | `DM_VK_ADAPT` takes the prewarm down a step after such a crash; not re-run yet |
| same | r49p1 | *Dragon Quest VII Reimagined*, *Dragon Quest XI S*, *Pokémon Legends: Z-A*: rainbow flicker; other games: black characters | buffer copies into software-decoded BCn textures copied raw blocks; copies from outside placed guest memory dropped | fixed after 0.1.5 (`3004dbb673`, `607c4732e9`, `27ba0dd2b0`, `8c35780bb9`, on top of `0280136d0e` and `b0d36b78e6` in 0.1.5); proven on the simulated path above |
| same | r49p1 | conformance with simulation 9/9; `fd_alias_probe: export allocation failed (-8)` | the opaque fd export path fails; the RG406V shows the same line and runs guest memory over AHardwareBuffers | that path has not run on a G925 yet |
| Poco X7 Pro, Mali-G720 MC7 | r49p1 | *EA SPORTS FC 27*: crash at match start in `vkUpdateDescriptorSets` (also on 0.1.3) | most likely a destroyed image view reaching a descriptor write while the image cache prunes; a diagnostic build that checks every view written (`20261217-071824-1927373-speicher`) found no such write and no crash on the G57 with a 48 MiB cache | the lifetime table now decides on Mali's system driver; proof from a G720 missing |
| Xiaomi `2511FPC34G`, Mali-G720 MC8 | r49p1 | the graphics self-test fails: a compute dispatch writes nothing | | open |
| Google Pixel Fold, Mali-G710 | r54p3 | *Dragon Ball Sparking! ZERO*: striped sky, red ground | the same raw BCn copies | fixed with the commits above, not re-run |
| same | PanVK faux123 2.0.0 | parts of characters black, no red line | not BCn; likely the driver's vertex fetch | waiting for a run on PanVK Mesa 27 |
| vivo `V2514`, Mali-G1-Ultra MC12 (Android 17) | r54p1 | *Hogwarts Legacy* (`0100F7E00C70E000`) on the 0.1.5 test build: characters, floor and walls black with coloured noise; the run was stopped by the player | 8 copies of 64 KiB to 1 MiB from outside placed guest memory (the device has no placed maps), most likely the same raw BCn copies as above; and 8 lines where a vertex-stage module reads textures through the pool on a device without `vertexPipelineStoresAndAtomics`, so a texture only that stage reads is never made | the fixes above should cover the copies, not re-run; the vertex-stage pool reads are open |
| Redmi K40 Gaming, Mali-G77 MC9 | PanVK Mesa 27.0.0-devel | reported start crashes and missing placed maps (an older core build, `c18119d5ab`) | the log sent shows placed maps used and no crash in 212 s of *Mario Kart 8 Deluxe* | the log of the crash is missing |
| Retroid Pocket 6, Adreno 740 | Qualcomm `512.676.53` | *The Legend of Zelda: Breath of the Wild* dark with single lights; correct on Turnip | paths only the system driver takes (one-lane subgroups, no `shaderInt64`, nearest fallback on depth formats, prewarm off) | a run with `DM_VK_SUBGROUP_PIN=1` asked for |

## Other checks

| Job | Compared | Result |
|---|---|---|
| `20261217-000413-1858603-hal-classic-rp` | ABBA, `DM_VK_CLASSIC_RP=1` on `7080434de5` | SMBW 21.29 against 21.09 FPS, GPU unchanged: no gain, off |
| `20261217-000419-1858639-hal-push-delta` | ABBA, `DM_VK_PUSH_DELTA=1` | SMBW 21.25 against 21.22 FPS: no gain on Mali, off there |
| `20261217-071559-1926481-hal-robust-buffer` | ABBA, `DM_VK_ROBUST_BUFFER=1` on `3f5a550b65` | SMBW 21.23 against 20.97 FPS; off by default then |
| `20261224-001143-1009614-core-mess` | ABBA, `DM_VK_ROBUST_BUFFER=1` on `a9afd8c2b1` | MvDK 50.9 / 50.8 against 50.7 / 49.5 FPS; SMBW 30.0 both ways (its cap), GPU 23.9 against 23.4 ms; same pictures; on by default with Arm's driver since |
| `20261217-080821-1945464-messung-t1r2` | the frame replay against the live frames | 9/9 replays exit 0; 5/5 read-back captures equal the live frame |
| `20261217-184356-2245546-feldtests-panvk-abort-aa` | SMO on PanVK Mesa 27.0.0-devel, six runs, A with the stall watchdog and the pass and GPU logs on, B plain | the earlier SIGABRT did not come back; the first A run ended in a SIGSEGV inside the PanVK driver at harness frame 5,965, not looked into yet; the other runs went through (B 18.86 to 19.14 FPS, A 13.62 and 13.65 FPS with the logs on) |
| `20261216-202141-1771919-gpu-counters` | SMBW on PanVK Mesa 27.0.0-devel `git-58f2c55854` | a crash in the driver at about 40 s, 2 of 2 runs; marked as a known bad build (`69bf65a20e`), not blocked |
