# Tester reports

Every report a tester sent about the core test builds and the release builds, in date order. The full record of each report (game version,
driver string, finding, evidence) is in the table of its GPU family: [Mali](mali.md#tester-reports),
[Adreno](adreno.md#tester-reports), [Xclipse](xclipse.md#tester-reports) and [PowerVR](powervr.md#tester-reports).
Checked on 2026-12-17 against the main line at `20e86386e2`.

Each report records the date of its log, the game with its title ID and version, the device with SoC, GPU and Android
version, the GPU driver and its version, the build (app version and commit), the symptom as the tester described it,
what the log shows, the status (fixed in a commit on the main line, or open and which part of the engine owns it) and
the lab jobs that checked it. Testers are not named.

A status of "fixed, not re-run" means the commit is on the main line and checked in the lab, but the tester's device has
not run a build with it yet.

## BCn copy fixes

Most Mali reports of rainbow flicker, striped skies and black textures on `core-0.1.5` come from one fault: on GPUs
without BCn sampling, buffer copies into a software-decoded BCn texture copied the compressed blocks as if they were
pixels, and copies from outside placed guest memory were dropped. The fixes on the main line after `core-0.1.5` are
`3004dbb673` (decode the blocks of such copies, and a source span that ran past the placed pool), `607c4732e9` (BC1
copied as decoded texels), `27ba0dd2b0` (no open pass before a decoded copy waits for its source) and `8c35780bb9` (row
stride checks), on top of `0280136d0e` (copies from outside placed guest memory staged through scratch memory) and
`b0d36b78e6` (software-BCn render target shadows), which `core-0.1.5` already had; since `79c7354226` the upload helpers decode BCn by default on Mali's system driver. The lab
proof is the simulated path on the RG406V's Mali-G57 (`20261217-144932-2115382-speicher-bcn-conformance`: `tex.bcn_copy`
3/3, maximum difference 0; `20261217-150858-2120673-speicher-bcn-route`), see [runtime-parts.md](runtime-parts.md#bcn-textures).
No tester device has run a build with them yet.

## From 2026-12-14

| Date | Game | Device and GPU | Driver | Build | Symptom | Status | Table |
|---|---|---|---|---|---|---|---|
| 2026-12-14 | *EA SPORTS FC 27* | Poco X7 Pro, Mali-G720 MC7 | system r49p1 | `core-0.1.3` | crash on the way into a match | open (memory) | [Mali](mali.md#tester-reports) |
| 2026-12-15 | *Ori and the Blind Forest: Definitive Edition*, build | Samsung `SM-S916B`, SM8550 | (build) | release `0.2.2.1` | build stops with a permission error | fixed in `dfa15b4061` | [Adreno](adreno.md#tester-reports) |
| 2026-12-16 | *Pokémon Legends: Z-A* | Xiaomi `2511FPC34I`, Mali-G720 MC8 | PanVK faux123 v1.1.9 | `core-0.1.4-dev` | low frame rate, then the game stops | open: needs a run on `core-0.1.5` | [Mali](mali.md#tester-reports) |
| 2026-12-16 | *Story of Seasons: Friends of Mineral Town* | Infinix `X6880`, Mali-G57 MC2 | PanVK faux123 v2.0.0 | `core-0.1.4-dev` | none | nothing to fix | [Mali](mali.md#tester-reports) |
| 2026-12-16 | *Persona 5 Royal* | Infinix `X6880`, Mali-G57 MC2 | PanVK faux123 v2.0.0 | `core-0.1.4-dev` | under 1 FPS after two minutes | open: needs a run on `core-0.1.5` | [Mali](mali.md#tester-reports) |
| 2026-12-16 | *The Legend of Zelda: Tears of the Kingdom* | Xiaomi `2511FPC34G`, Mali-G720 MC8 | system r49p1 | `core-0.1.5` | picture stays behind the start screen | write-back fixed in `d59a766d6d`; start screen open (app) | [Mali](mali.md#tester-reports) |
| 2026-12-16 | *DRAGON BALL Sparking! ZERO* | Xiaomi `2511FRT34C`, Mali-G720 MC8 | system r49p1 | `core-0.1.5` | rainbow-striped sky | fixed, not re-run (BCn copy fixes) | [Mali](mali.md#tester-reports) |
| 2026-12-16 | *EA SPORTS FC 27* | Poco X7 Pro, Mali-G720 MC7 | system r49p1 | rebuilt `core-0.1.5` | crash into a match, black streaks | open (memory) | [Mali](mali.md#tester-reports) |
| 2026-12-16 | *Borderlands 3 Ultimate Edition*, two runs | Infinix `X6833B`, Mali-G57 MC2 | PanVK faux123 v2.1.0-beta-4 | `core-0.1.5` | picture and input freeze | open | [Mali](mali.md#tester-reports) |
| 2026-12-16 | *Borderlands 3 Ultimate Edition* | Infinix `X6833B`, Mali-G57 MC2 | system r32p1, Vulkan 1.1 | `core-0.1.5` | readiness fails, start forced | fixed in `54488d3772` | [Mali](mali.md#tester-reports) |
| 2026-12-16 | *DRAGON QUEST XI S*, two runs | Poco F6, Adreno 735 | Turnip and system 512.762.18 | `core-0.1.5` | audio crackles, frame drops, black scenery for seconds | open (audio, HAL) | [Adreno](adreno.md#tester-reports) |
| 2026-12-16 | *The Legend of Zelda: Breath of the Wild* | Retroid Pocket 6, Adreno 740 | system 512.676.53 and Turnip | `core-0.1.5` | dark on the system driver | open (HAL) | [Adreno](adreno.md#tester-reports) |
| 2026-12-16 | not named, no log | Adreno phone | Turnip 27.0.0-R2 | `core-0.1.5` | drops, hang on the way back to the title screen at 60 FPS | open: log asked for | [Adreno](adreno.md#tester-reports) |
| 2026-12-16 | *Batman: Arkham Asylum*, build | Xiaomi `2602BPC18G`, MT6991 | (build) | test `0.2.2-rc1` | build stops at the shaders | fixed in release `0.2.2.1` | [Mali](mali.md#tester-reports) |
| 2026-12-16 | *NieR:Automata*, two runs | Poco F6, Adreno 735 | Turnip | `core-0.1.5` | the game ended several times | no fault found: stopped by the player | [Adreno](adreno.md#tester-reports) |
| 2026-12-16 | *SONIC X SHADOW GENERATIONS*, two runs | Poco F6, Adreno 735 | Turnip | `core-0.1.5` | the game ended at 3.8 GB | open: hand-over to the second program | [Adreno](adreno.md#tester-reports) |
| 2026-12-16 | graphics self-test | Xiaomi `2511FPC34G`, Mali-G720 MC8 | system r49p1 | `core-0.1.5` | self-test fails | open (HAL) | [Mali](mali.md#tester-reports) |
| 2026-12-16 | *Demon Slayer -Kimetsu no Yaiba- The Hinokami Chronicles 2* | Xiaomi `2511FPC34G`, Mali-G720 MC8 | not logged | `core-0.1.5` | stops 2 s after start | open (build engine) | [Mali](mali.md#tester-reports) |
| 2026-12-16 | on-screen controller layout file | (none) | (none) | `core-0.1.5` | a shared layout, no fault | nothing to fix | (none) |
| 2026-12-16 | update from `core-0.1.4-dev` to `core-0.1.5`, no log, several testers | all | all | `core-0.1.5` | "package is invalid" on update | the build had version code `300000` below `300004`; the rebuilt `core-0.1.5` (`2e1d114176`) has `300005` | (none) |
| 2026-12-16 | "`core-0.1.5` brings the old bugs back", no log, several testers | all | all | `core-0.1.5` | games that ran on `core-0.1.4` broken again | open: no regression found in the commits; testers asked whether they reinstalled and which driver is set | (none) |
| 2026-12-17 | *Pokémon: Let's Go, Pikachu!*, run and build | vivo `I2507`, Mali-G615 MC2 | system r44p1 | rebuilt `core-0.1.5` | 42-minute build | run: no fault; build: fixed in `0e76f9203f` | [Mali](mali.md#tester-reports) |
| 2026-12-17 | conformance, simulated Mali | Xiaomi `2506BPN68G`, Immortalis-G925 MC12 | system r49p1 | rebuilt `core-0.1.5` | none | 9/9 | [Mali](mali.md#tester-reports) |
| 2026-12-17 | *Luigi's Mansion 3* | Xiaomi `2506BPN68G`, Immortalis-G925 MC12 | system r49p1 | `core-0.1.5` | crash at start, four times | open (HAL) | [Mali](mali.md#tester-reports) |
| 2026-12-17 | *DRAGON QUEST VII Reimagined*, *Pokémon Legends: Z-A*, *DRAGON QUEST XI S* | Xiaomi `2506BPN68G`, Immortalis-G925 MC12 | system r49p1 | `core-0.1.5` | rainbow flicker | fixed, not re-run (BCn copy fixes); *Z-A* most likely (its log has no copy line); the GPU stall lines of *DQ XI S* open | [Mali](mali.md#tester-reports) |
| 2026-12-17 | *Pokémon Violet*, and a *Trails* game without a log | Xiaomi `2506BPN68G`, Immortalis-G925 MC12 | system r49p1 | `core-0.1.5` | black characters, missing textures | most likely the BCn copies, unconfirmed | [Mali](mali.md#tester-reports) |
| 2026-12-17 | *The Legend of Zelda: Link's Awakening* | Xiaomi `2506BPN68G`, Immortalis-G925 MC12 | system r49p1 | `core-0.1.5` | none | nothing to fix | [Mali](mali.md#tester-reports) |
| 2026-12-17 | *Mario Kart 8 Deluxe* | Xiaomi `M2012K10C`, Mali-G77 MC9 | PanVK Mesa 27.0.0-devel | `core-0.1.0` build | start crashes with other PanVK builds | open: crash logs asked for | [Mali](mali.md#tester-reports) |
| 2026-12-17 | *DRAGON BALL Sparking! ZERO* | Google Pixel Fold, Mali-G710 | system r54p3 | rebuilt `core-0.1.5` | striped sky, red ground | fixed, not re-run (BCn copy fixes) | [Mali](mali.md#tester-reports) |
| 2026-12-17 | *DRAGON BALL Sparking! ZERO* | Google Pixel Fold, Mali-G710 | PanVK faux123 v2.0.0 | rebuilt `core-0.1.5` | black hair and body | open (HAL) | [Mali](mali.md#tester-reports) |
| 2026-12-17 | conformance, Standard and simulated Mali | Google Pixel Fold, Mali-G710 | system r54p3 | rebuilt `core-0.1.5` | none | 9/9 in both modes | [Mali](mali.md#tester-reports) |
| 2026-12-17 | *SONIC X SHADOW GENERATIONS*, build and both sides | Poco F6, Adreno 735 | Turnip | `core-0.1.5` | the second program's save gone after a rebuild | open (app) | [Adreno](adreno.md#tester-reports) |
| 2026-12-18 | *Hogwarts Legacy*, run and build | vivo `V2514`, Mali-G1-Ultra MC12 | system r54p1 | rebuilt `core-0.1.5` | black surfaces with coloured noise; two shaders not made | copies most likely fixed, not re-run; vertex-stage texture reads open (off by default); two shaders open | [Mali](mali.md#tester-reports) |
| 2026-12-18 | *Monster Hunter Rise* | INFINIX `X6880`, Mali-G57 MC2 | PanVK v4.0.1 (Mesa 27.0.0) | `core-0.1.4-dev` | GPU hang at frame 123, then an ANR in the share-log dialog | open (memory): PanVK has no sparse binding here, so the storage buffers' window cannot be made | [Mali](mali.md#tester-reports) |
| 2026-12-18 | *Hogwarts Legacy*, preparing shaders | Mali (model not known) | PanVK Mesa 27.0.0-devel (`f434375`) | not known | reported stuck at 8,616 of 20,773 programs overnight (one screenshot) | open (GPU HAL): log and build number asked for; a hung compile also blocks Play anyway | [Mali](mali.md#tester-reports) |
| 2026-12-18 | *Batman: Arkham Knight* | INFINIX `X6878`, Adreno 810 | Turnip_A8xx_P1-Fix | rebuilt `core-0.1.5` | no picture errors, 25 FPS average, 1% low 10 | GPU-bound at full render scale, not shaders; lower render scale advised | [Adreno](adreno.md#tester-reports) |
| 2026-12-18 | conformance, Standard and simulated Mali | INFINIX `X6878`, Adreno 810 | system `QualcommStock` | rebuilt `core-0.1.5` | none | 9/9 in both modes | [Adreno](adreno.md#tester-reports) |
| 2026-12-18 | *Hogwarts Legacy*, run | INFINIX `X6878`, Adreno 810, 7.4 GB | Turnip_A8xx_P1-Fix | rebuilt `core-0.1.5` | Android ended the game for memory after 16 minutes; a flicker once | open (GPU HAL, memory, app): the memory rule uses `MemAvailable` only and its advice is not applied; the launcher should offer RAM saver on a phone with under 3 GB available. The flicker (one dropped copy) is not explained by the BCn copy fixes | [Adreno](adreno.md#tester-reports) |
| 2026-12-18 | *Monster Hunter Rise*, run | INFINIX `X6878`, Adreno 810 | Turnip_A8xx_P1-Fix | rebuilt `core-0.1.5` | no picture errors, about 27 FPS, 85 stutters | GPU load at full render scale, not shaders or memory; lower render scale advised | [Adreno](adreno.md#tester-reports) |
| 2026-12-18 | *Pokémon Legends: Arceus*, run | INFINIX `X6878`, Adreno 810 | Turnip_A8xx_P1-Fix | rebuilt `core-0.1.5` | no picture errors, about 27 FPS, 71 stutters | GPU load at full render scale, not shaders or memory | [Adreno](adreno.md#tester-reports) |
| 2026-12-20 | conformance, Standard | Poco X7 Pro, Mali-G720 MC7 | system r49p1 | `0.3.0-core.1.5` | none | 9/9 `PASS-FALLBACK`, `perf.soak` `73.53 fps`, `mem.leak_10k` `0.000 MiB`, `export allocation failed (-8)` (predates `#57`) | [Mali](mali.md#tester-reports) |
| 2026-12-20 | *Monster Hunter Rise*, Zip 1 | Poco X7 Pro, Mali-G720 MC7 | system r49p1 | `0.3.0-core.1.5` | `vk-prewarm` `SIGSEGV` (`cmpbe_v2_compile_multiple_shaders`) | `pso_single_slot = true` on `MaliStock` (should fix, not yet proven on `r49p1`) | [Mali](mali.md#tester-reports) |
| 2026-12-20 | *Monster Hunter Rise*, Zip 2 | Poco X7 Pro, Mali-G720 MC7 | PanVK faux123 v2.0.0 | `0.3.0-core.1.5` | `1526 MiB > 1024 MiB` `.parts` mismatch, SSBO truncation before `-4` | `.parts` cap + unlink in `vka_pso.c` (should fix); 4 MiB SSBO downward mirror routed to `0.1.7` | [Mali](mali.md#tester-reports) |
| 2026-12-20 | *Monster Hunter Rise*, Zip 3 | Poco X7 Pro, Mali-G720 MC7 | PanVK kbase Mesa 27.0.0-devel (`f434375`) | `0.3.0-core.1.5` | `1,523,099,976 B` `.parts`; OOM line masking `vk-psoprep1` `SIGSEGV` | `.parts` cap + unlink and `prep_guard` reword (should fix, not yet proven on `r49p1`) | [Mali](mali.md#tester-reports) |
| 2026-12-21 | conformance, Standard | Retroid Pocket 4 Pro, Mali-G77 MC9 | system `r32p1` (Vulkan `1.1.177`) | `0.3.0-core.1.5` | none | `1 PASS / 8 SKIP`, `0` fail, `GenericFallback` / `ShadowBufferPool` | [Mali](mali.md#tester-reports) |
| 2026-12-21 | *Persona 4 Golden* | Retroid Pocket 4 Pro, Mali-G77 MC9 | system `r32p1` (Vulkan `1.1.177`) | `0.3.0-core.1.5` | black screen | readiness `FAIL` (`Vulkan 1.1`, needs `1.2+`); guarded in `54488d3772` | [Mali](mali.md#tester-reports) |
| 2026-12-21 | *Persona 4 Golden* | Retroid Pocket 4 Pro, Mali-G77 MC9 | PanVK faux123 v2.0.0 (Mesa 26.3.0-devel) | `0.3.0-core.1.5` | slow (`7.9 fps` avg, `5.2-5.7` steady) | open (HAL): `vkCmdPushDescriptorSetKHR` escalated `52.39 -> 385.69 ms/frame`; `DM_VK_PUSH_DESC=0` candidate | [Mali](mali.md#tester-reports) |
| 2026-12-21 | *Persona 4 Golden* | Retroid Pocket 4 Pro, Mali-G77 MC9 | PanVK kbase Mesa 27.0.0-devel (`f434375`) | `0.3.0-core.1.5` | colorful glitched screen (`59.8 fps`) | open (driver): `placed maps no`, zero rendering `[RED]` lines | [Mali](mali.md#tester-reports) |
| 2026-12-21 | *Persona 4 Golden*, run and build | Retroid Pocket 4 Pro, Mali-G77 MC9 | malisx2 0.7.2 (`r44p1`) | `0.3.0-core.1.5` | none (`59.4-60.0 fps`) | nothing to fix; clean `30.9 MiB` / 26 shaders build | [Mali](mali.md#tester-reports) |
| 2026-12-22 | conformance (`peanuts-conformance/2`), Standard | `vivo V2404`, Adreno 720 | system `QualcommStock` (Vk `1.3.128`) | `core-0.1.6` (`24ce8a91a101`) | none | 12/12 PASS (`0` fallback, `151.35 FPS`, `-0.11 MiB` leak) | [Adreno](adreno.md#tester-reports) |
| 2026-12-22 | conformance (`peanuts-conformance/2`), Standard and SimMali (Simulated Mali on Adreno 810, not a real Mali GPU) | `INFINIX X6878`, Adreno 810 | system `QualcommStock` (`800.74`, Vk `1.3.284`) | `core-0.1.6` (`24ce8a91a101`) | none | Std 12/12 PASS (`359.84 FPS`); SimMali 12/12 PASS-FALLBACK (`353.85 FPS`, `tex.bcn_copy` `7/7`, minor `driver_profile.memory_strategy` print mismatch) | [Adreno](adreno.md#tester-reports) |
| 2026-12-22 | *EA SPORTS FC 27*, build and playtest | `vivo V2404`, Adreno 720 | `Turnip_A6xx_A7xx_P1-Fix` (`git-2648b2059f`) | `core-0.1.6` (`24ce8a91a101`) | `19m` at `28.99 FPS` avg (`193` stutters); `ZBIC` split fallback; `hal-adapt` collapsed cache to `80-106 MiB` | open (HAL/memory, packer); `summary.txt` mislabels user stop as `SIGKILL` | [Adreno](adreno.md#tester-reports) |
| 2026-12-22 | *Red Dead Redemption* | `vivo V2404`, Adreno 720 | `Turnip_A6xx_A7xx_P1-Fix` (`git-2648b2059f`) | `core-0.1.6` (`24ce8a91a101`) | `6m` at `29.51 FPS` avg (`0` `[RED]`); `.bss` major faults collapsed cache to `32 MiB` | open (HAL/memory); `summary.txt` mislabels user stop as `SIGKILL` | [Adreno](adreno.md#tester-reports) |
| 2026-12-22 | *Pokémon Legends: Z-A* | `INFINIX X6878`, Adreno 810 | `Turnip_A8xx_P1-Fix` (`git-b6d490eaa1`) | `core-0.1.6` (`24ce8a91a101`) | `4m` at `27.26 FPS` avg (`0` `[RED]`, `trim=1` at `1,147 MiB` free) | clean run; monitor `trim=1` cache shrink | [Adreno](adreno.md#tester-reports) |
| 2026-12-22 | *Pokémon Legends: Z-A* | `INFINIX X6878`, Adreno 810 | system `QualcommStock` (`800.74`) | `core-0.1.6` (`24ce8a91a101`) | `2m` at `22.45 FPS` avg; replay drain `36.4-42.8 ms`; GPU hang at frame `2,228/2,229` | open (HAL/driver: midpass split, bg PSO burst hang, `D24_UNORM_S8_UINT` blit dst) | [Adreno](adreno.md#tester-reports) |
| 2026-12-21 | *Persona 4 Golden*, build bundle | Retroid Pocket 4 Pro, Mali-G77 MC9 | (build) | `core-0.1.6` (`24ce8a91a101`) | none (no build ran in the `core-0.1.6` process; embedded `core-0.1.5` already-built log and `valhall-native-2.3.1` job) | nothing to fix | [Mali](mali.md#tester-reports) |
| 2026-12-21 | *Persona 4 Golden*, runtime log | Retroid Pocket 4 Pro, Mali-G77 MC9 | PanVK kbase Mesa 27.0.0-devel (`f434375`) | `core-0.1.6` (`24ce8a91a101`) | vertical gray/black bar corruption, audio only (`59.26 FPS`, `0` rendering `[RED]`); earlier `Mesa 26.3.0-devel r4` `SIGSEGV` in `logcat.txt` | open (driver / WSI): suspect WSI/AFBC/stride mismatch; A/B `DM_VK_PRESENT_SGSR=0`, `DM_VK_PRESENT_ROT=0`, `DM_VK_RG_RULES=0` | [Mali](mali.md#tester-reports) |
| 2026-12-22 | *Batman: Arkham Knight* | `INFINIX X6878`, Adreno 810 | `Turnip_A8xx_P1-Fix` (`git-b6d490eaa1`) | `core-0.1.6` (`24ce8a91a101`) | `15m` at `26.58 FPS` avg (`1% low 11.14`, `207` stutters, `0` `[RED]`); `hal-adapt` `trim=2` collapsed cache to `103-104 MiB` (`1,317` evicted / `77.3 MiB`) | post-`core-0.1.6` fix `a6faae523a` should prevent this collapse (not yet proven on `X6878`) | [Adreno](adreno.md#tester-reports) |
| 2026-12-22 | *Batman: Arkham Knight* | `INFINIX X6878`, Adreno 810 | system `QualcommStock` (`800.74`) | `core-0.1.6` (`24ce8a91a101`) | `10m` at `25.63 FPS` avg (`1% low 10.72`, `154` stutters, `0` `[RED]`, GPU `18.5 ms`); `hal-adapt` `trim=2` collapsed cache to `36 MiB` (`3,553` evicted / `211.7 MiB`) | post-`core-0.1.6` fix `a6faae523a` should prevent this collapse (not yet proven on `X6878`) | [Adreno](adreno.md#tester-reports) |
| 2026-12-22 | conformance (`peanuts-conformance/2`), Standard | `samsung SM-S948B`, Adreno 840 | system `QualcommStock` (`0x8034a013`, Vk `1.4.295`) | `core-0.1.6` (`24ce8a91a101`) | none | `12/12 PASS` (`12.650 s`, `ExportedAlias`, `965.89 fps`, `-0.344 MiB` leak, `0/255` BCn) | [Adreno](adreno.md#tester-reports) |
| 2026-12-22 | conformance (`peanuts-conformance/2`), Standard | `nubia NX779J`, Adreno 750 | system `QualcommStock` (`0x802fa02c`, Vk `1.3.128`) | `core-0.1.6` (`24ce8a91a101`) | none | `12/12 PASS` (`12.927 s`, `ExportedAlias`, `235.83 fps`, `-0.258 MiB` leak, `0/255` BCn) | [Adreno](adreno.md#tester-reports) |
| 2026-12-22 | conformance (`peanuts-conformance/2`), Standard | `samsung SM-G990U1`, Adreno 660 | system `QualcommStock` (`0x80212000`, Vk `1.1.128`) | `core-0.1.6` (`24ce8a91a101`) | none | `1 PASS / 11 SKIP` (`0.009 s`, `GenericFallback` / `ExportedAlias`, Vulkan 1.1; submitted 3 identical times, recorded once) | [Adreno](adreno.md#tester-reports) |
| 2026-12-22 | conformance (`peanuts-conformance/2`), Standard | `INFINIX X6833B`, Mali-G57 MC2 | system `r32p1` (`0x8001000`, Vk `1.1.177`) | `core-0.1.6` (`24ce8a91a101`) | none | `1 PASS / 11 SKIP` (`0.108 s`, `GenericFallback` / `ShadowBufferPool`, Vulkan 1.1) | [Mali](mali.md#tester-reports) |
| 2026-12-22 | conformance (`peanuts-conformance/2`), Standard | `samsung SM-S711U`, Adreno (TM) 730 | system `QualcommStock` (`0x80267067`, Vk `1.1.128`) | `core-0.1.6` (`24ce8a91a101`) | none | `1 PASS / 11 SKIP` (`0.012 s`, `GenericFallback` / `ExportedAlias`, `bcn=true`, Vulkan 1.1) | [Adreno](adreno.md#tester-reports) |
| 2026-12-22 | *Pokémon Scarlet*, build log | `vivo V2404`, SM7550 | (build) | `core-0.1.6` (`24ce8a91a101`) | none (`28 m 45 s`, `35,937` sh, `0` failed) | open (packer): `arc/data.trpfs` `8.02 GB > 512 MiB` fallback; multi-version profile prefix/`issubset` bug disabled targeted Trinity | [Adreno](adreno.md#tester-reports) |
| 2026-12-22 | *Pokémon Legends: Arceus*, build log | `INFINIX X6878`, SM7635 | (build) | `core-0.1.6` (`24ce8a91a101`) | none (`3 m 41 s`, `12,851` sh) | clean rebuild; Rust fallback on `ai.gfpak` comp 3 Oodle Kraken | [Adreno](adreno.md#tester-reports) |
| 2026-12-22 | *Batman: Arkham Knight*, build log | `INFINIX X6878`, SM7635 | (build) | `core-0.1.6` (`24ce8a91a101`) | none (`2 m 59 s`, `21,923` sh, `0` failed) | clean rebuild; Rust skipped `#UE3@` | [Adreno](adreno.md#tester-reports) |
| 2026-12-22 | *Hogwarts Legacy*, build log | `INFINIX X6878`, SM7635 | (build) | `core-0.1.6` (`24ce8a91a101`) | `2` shaders failed (`>64` bindings), `30 m 56 s` (`65,047` sh) | UEPak Oodle fallback; known `2` >64-binding shaders; kept old `878 MB` lib | [Adreno](adreno.md#tester-reports) |
| 2026-12-22 | *Pokémon Legends: Z-A*, build log | `INFINIX X6878`, SM7635 | (build) | `core-0.1.6` (`24ce8a91a101`) | Android 6 h `dataSync` FGS timeout; resumed (`11 m 37 s` active) | clean resume from `4,352` cached results (`28,603` sh, `targeted Trinity: 2,472/13,181`) | [Adreno](adreno.md#tester-reports) |
| 2026-12-22 | *Borderlands 3 Ultimate Edition*, runtime log | `INFINIX X6833B`, Mali-G57 MC2 | `PanVK faux123 universal v2.1.0-beta-12` (Mesa `26.3.0-devel git-d7fad555c6`) | `core-0.1.6` (`24ce8a91a101`) | `21 m 40 s` at `10.70 fps` avg (`408` stutters, `0` fatal); `hal-adapt` collapsed cache `768 -> 77 MiB` | post-`0.1.6` fix `a6faae523a` should prevent this collapse (not yet proven on `X6833B`); `last-exit.txt` `state=stopped` vs `SIGKILL` | [Mali](mali.md#tester-reports) |

## Before 2026-12-14 (`core-0.1.0` to `core-0.1.4`)

The game reports of the earlier waves, with their full rows in [playtests-and-builds.md](playtests-and-builds.md). The
conformance reports of these waves are in the device tables of [README.md](README.md), [mali.md](mali.md),
[adreno.md](adreno.md), [xclipse.md](xclipse.md) and [powervr.md](powervr.md).

| Wave | Game | Device and GPU | Driver | What the report showed |
|---|---|---|---|---|
| `core-0.1.0` to `core-0.1.2` | *Batman: Arkham Asylum* | Samsung Galaxy S24 FE (`SM-S731B`), Xclipse 940 | Samsung system driver and Mesa RADV 27.0 | six logs; a host-event probe timeout on RADV and patchy ground textures, both gone by `core-0.1.2` ([xclipse.md](xclipse.md)) |
| `core-0.1.0` | *Pokémon Legends: Z-A* | Mali-G720 MC8 | PanVK faux123 v1.1.9 | 28 to 30 FPS, then a device loss at frame 5,536 |
| `core-0.1.0` | *NBA 2K26* | Adreno | Turnip | 378 s at 59.7 to 60.3 FPS, no graphics red line |
| `core-0.1.1` | *Pokémon Legends: Arceus*, build | Infinix `X6878`, SM7635 | (build) | the direct dump split failed on a Python import path; fixed in `core-0.1.2` |
| `core-0.1.2` | *The Legend of Zelda: Breath of the Wild* | Samsung `SM-S948B`, Adreno 840 | Turnip T30 | 480 s at 59.86 FPS; the build fell back to CPython for add-ons, fixed in `core-0.1.3` |
| `core-0.1.2` | *SONIC X SHADOW GENERATIONS* | Poco F6, Adreno 735 | Turnip and system 512.762.18 | 30 to 35 FPS under heat caps on Turnip; prewarm off on the system driver |
| `core-0.1.2` to `core-0.1.4` | *EA SPORTS FC 27* | Poco X7 Pro, Mali-G720 MC7 | system r49p1 | a depth copy without a pipeline (fixed), then the driver crash that continues above |
| `core-0.1.4` | *NieR:Automata* | Poco F6, Adreno 735 | two Turnip builds | 32.9 and 25.4 FPS median, one run over 40 minutes, no red line |
| `core-0.1.4` | *Untitled Goose Game* | Xiaomi `2312DRAABI`, Mali-G57 MC2 | system, malisx2 0.7.1, PanVK 27.0.0-devel, PanVK faux123 v2.0.0 | 24.8 to 33.5 FPS on all four |
| `core-0.1.4` | *The Legend of Zelda: Breath of the Wild* | Poco X7 Pro, Mali-G720 MC7 | system r49p1 | 41.39 FPS on average, a colour target in format `0x49` refused, then a memory kill; fixed in `core-0.1.5` |
| `core-0.1.4` | *The Legend of Zelda: Breath of the Wild* | Infinix `X6880`, Mali-G57 MC2 | system Vulkan 1.1, MaliSX2 0.7.0, PanVK faux123 v2.0.0 | blocked below Vulkan 1.2 on the system driver; 3 to 30 FPS on the other two |
