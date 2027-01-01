# Adding a game that has no profile yet

> [!NOTE]
> Game profiles and build kits are now managed in [peanuts-kits](https://github.com/davdxpx/peanuts-kits). Open new game kit pull requests and **Kit in progress** claims there. The steps below remain for reference and for existing profiles in this repository.

[BUILDER.md](BUILDER.md) builds a game whose profile is already in `games/<title ID>/`, and stops with `no profile for <id> in games` otherwise. This page covers that second case. It takes a Switch 1 game with no profile, in Peanuts or in Banana Native, to a pack that plays on the device and a pull request. It was first walked end to end with Kirby's Return to Dream Land Deluxe (`01006B601380E000`, base game only) on macOS and an AYN Thor; see [its note](../../games/01006B601380E000/README.md).

Most of the work is automatic. Two things decide how long it takes:

- **Does Banana Native already have a profile?** `ls games/<title ID>`. If it does, skip to [Pack](#5-pack) and [Test](#7-test-on-the-device): the profile is tested upstream and only Peanuts' list is missing it.
- **Does the game boot?** A provisional profile is a guess. A game that crashes or draws wrong needs a bring-up ([peanuts-docs/agents](../agents/README.md), the [symptom index](../agents/symptoms.md)), which can take days.

Keep every game file and everything made from it outside the repository, beside the game (`<work dir>` below). Never commit or share them ([CONTRIBUTING.md](../../CONTRIBUTING.md#commit-and-pr-rules)).

## Recommended toolset (Mistel Studio, CLI, and MCP)

You can run the manual steps below by hand or drive the whole bring-up loop through [Mistel](https://github.com/davdxpx/mistel) (`Mistel Studio`, `mistel-cli`, or the local `mistel-cli mcp` server). One-click setup installs an isolated toolchain (Python 3.14, Git, CMake, Ninja, compiler tooling, `spirv-tools`, `.NET`, `fonttools`, `capstone`, `lz4`, `zbic`, and `nximport_cli`), links your engine checkout under Settings › **Engines and keys**, and registers `prod.keys` and firmware once centrally without copying keys into projects or kits.

The four Studio areas and matching CLI/MCP actions map onto every stage of bringing up and updating a game:

- **Game & Build:** Ingest base `.nsp`/`.xci` and update packages into a `.nup`, unpack `--heads` or dumps, run survey and provisional profile heuristics, split shaders, match device crash logs against [symptoms.md](../agents/symptoms.md), and port offsets/patterns across game updates.
- **Kit Editor:** Edit `kit.toml`, typed `profile/runtime.toml`, `expect`-verified `profile/patches.toml` (`patch-ops/1`), `profile/anchors.toml`, `display/screen.toml`, and zero-game-data content recipes ([pnk-kits.md](pnk-kits.md)).
- **Device Lab:** Launch isolated smoke tests on `dev.nxnative.android.test.peanuts` (release app refused in code) using a copied `DM_SAVE` workspace, collect logs/screenshots/FPS/thermal/power/RAM readings, and pull prewarm `.seed` files.
- **Export & Verify:** Run dry-run checks, export `.pnk` archives, verify against a local dump and trust list, and sign releases offline via the OS keychain (`mistel-cli mcp` excludes signing tools so only a human signs releases).

Use `pnk-check` from [davdxpx/pnk-crates](https://github.com/davdxpx/pnk-crates) (`probe`, `install`, `compile-profile`, `diff-impact`) for standalone kit inspection and `profile.bin` checks.

## Crucial steps (the ones that cost hours when missed)

1. **Put the packer's Python first on `PATH`**, also for Gradle: macOS's own `python3` (3.9) cannot import `games/game.py`, and Gradle's `:nxGenericProfiles` fails with `SyntaxError: f-string expression part cannot include a backslash`.
2. **Run the shader split by hand.** `build_ipa_from_nsp.py` writes the provisional profile and stops: it has no shader split any more (it ran on the Mac with the removed iPhone and Mac stages). Its `shader_map.tsv` is then a header only, and the pack has `0 of 0 MB` of shaders.
3. **Make the pack from the `.nup`**, the file the device plays, not from the extracted dump folder.
4. **Give the test app its own Keys and Firmware.** A test app is a separate app with its own data, and the release app's settings do not carry over. Without the firmware's shared fonts, some games crash at startup on a missing glyph (`CRASH sig=11 … x1=0x25a1`: U+25A1). Such a game goes into `FontGate.NEED_FONTS`.
5. **Start the game from the Peanuts library**, not with an `am start` intent. The library's Play writes `PN_BUILD_ID` (the whole build ID that a companion's native module checks) into the game's env lines. Without it the companion log says `native module rejected this game build` with a black second screen.
6. **Never install a local build over the release app.** It is signed with another key, so Android refuses the update, and uninstalling the release deletes its saves. Build the test app under another id ([step 6](#6-a-test-app)).
7. **Test on the system driver and on Turnip**, and say in the pull request what you did not test.

## 0. Setup (once)

- The packer's environment (`packer/environment.yml`: Python 3.14 with `lz4`, `capstone`, `fonttools`; .NET 10; `spirv-val`). `fonttools` is also needed by `build_ipa_from_nsp.py`.
  ```sh
  export PATH=<env>/bin:$PATH DOTNET_ROOT=<env>/lib/dotnet
  python -m pip install fonttools      # if build_ipa_from_nsp.py says it is missing
  ```
- For the test APK ([step 6](#6-a-test-app)): JDK 17 or 21 (the Gradle wrapper, 8.14, does not run on JDK 27), the Android SDK with `platforms;android-36` and build-tools, and NDK 28.2.13676358. A local `app/local.properties` (git-ignored) holds `sdk.dir=<Android SDK>`. On macOS:
  ```sh
  brew install openjdk@21
  brew install --cask android-commandlinetools
  sdkmanager --sdk_root=<Android SDK> --licenses
  sdkmanager --sdk_root=<Android SDK> "platforms;android-36" "build-tools;36.0.0" "ndk;28.2.13676358"
  ```
- Your own `prod.keys` and firmware, and `adb` to the device.

## 1. The `.nup`

```sh
.build/nximport/nximport_cli --keys <prod.keys> nup "<work dir>/<Name> [<TITLE ID>][v<version>].nup" <title id in lower case> <base .nsp> [<update .nsp> ...]
.build/nximport/nximport_cli --keys <prod.keys> icon <base .nsp> <title id in lower case> "<work dir>/<Name> [<TITLE ID>][v<version>].png"
```

The second line writes the title's icon beside the `.nup`, under the same name with `.png`. A `.nup` holds no icon: the library shows the PNG beside it, and [step 7](#7-test-on-the-device)'s `push-pack.py` copies it to the device with the `.nup`. Without it the game's cover is its first letter. `peanuts_build.py` writes this PNG itself.

`peanuts_build.py <files> --dry-run` builds `nximport_cli` first if it is missing, then stops at the profile check.

**A collection whose games are programs of their own.** `nximport_cli --keys <prod.keys> probe <base .nsp>` prints a `programs` line when the title has more than one program (Hotline Miami Collection: `0 1 2`, a picker and two games, which the picker starts with `nn::oe::ExecuteProgram`; the host runs one program). Make a `.nup` of each game with `nup --program <n>`, same arguments otherwise, and give each its own profile under its program ID (the application's ID with `n` in the low byte, as `main.npdm` says): each is then a game of its own in the library. [01, multi-program updates](../../peanuts-docs/agents/01-extract.md).

## 2. A dump folder and the survey

The survey and the shader split read a dump folder, not a `.nup`:

```sh
python scripts/nup-extract.py "<work dir>/<Name>.nup" "<work dir>/dump"
python scripts/build_ipa_from_nsp.py "<work dir>/dump" --survey-only
```

Read `<work dir>/dump/<TITLE ID>_survey/survey.md`: modules and build IDs, SDK, engine, shader containers, `[RED]` lines. A 32-bit game stops here and cannot run. Then compare it with a profile of the same engine or SDK: `grep` the notes in `games/*/README.md` for the engine name and the SDK.

**When the dump does not fit on the disk.** A dump is as large as the `.nup`, on top of it, and a `.nup` with an update can be much larger than the game's files (Diablo III: 17.9 GB of `.nsp` files, a 29.9 GiB `.nup`; the importer prints the total in its first progress lines, so stop it there if it will not fit). The survey reads little of the RomFS: each file's path, its size and its first 32 bytes, and the NRO files whole. `--heads` makes a folder with exactly that, a few MB plus the code modules:

```sh
python scripts/nup-extract.py "<work dir>/<Name>.nup" "<work dir>/heads" --heads
python scripts/build_ipa_from_nsp.py "<work dir>/heads" --survey-only
```

It is not a dump. The survey and the provisional profile ([step 3](#3-the-provisional-profile-and-the-shader-split)) may read it; the shader split must read the game itself, and it reads a `.nup` in place: give it `"<Name>.nup:update/<version>/romfs"` and `"<Name>.nup:update/<version>/exefs/main"` (`:base/…` for a game without an update) where the commands below have the dump's folders. The pack step reads the `.nup` as well, so such a game needs no dump at all. In zsh, write `"${N}:update/…"` when the path is in a variable: `"$N:update"` is zsh's upper-case modifier and gives a path that does not exist.

## 3. The provisional profile and the shader split

```sh
python scripts/build_ipa_from_nsp.py "<work dir>/dump"
```

This writes `<work dir>/dump/<TITLE ID>_build/profile/<TITLE ID>/game.tsv`. On a PC it then stops with a `[RED] tools not found: xcodebuild` line, the check for the removed iPhone stages, which is fine here. The profile is there before the stop, with header-only shader tables. Nothing measures its memory keys any more (the heap check booted the game in the removed Mac host): the memory keys stay the survey's guess, so take them from the closest profile of the same engine when its note says the guess failed there.

Then split the shaders into that profile; for a game with updates, `<romfs>` and `<main>` are comma-separated lists, one per version:

```sh
P="<work dir>/dump/<TITLE ID>_build/profile/<TITLE ID>"
DM_GAMES_DIR="<work dir>/dump/<TITLE ID>_build/profile" DM_GAME=<TITLE ID> \
python packer/shader_split.py "<work dir>/dump/base/romfs" "<work dir>/dump/base/exefs/main" "<work dir>/split/pkg" \
    "$P/shader_map.tsv" "$P/shader_facts.tsv" "$P/shader_pairs.tsv" "$P/pso_pairs.tsv"
```

Its last line counts the shaders (`shaders: 47099 (compute 62, pixel 32861, vertex 14176); …`). Zero means the game keeps its shaders in a form `shader_split.py` does not read yet ([04-graphics.md](../agents/04-graphics.md)).

### Games the PC split cannot read

Three kinds were met, and each shows within minutes, before any long step. Such a game is not readable by the PC split: it needs a provisional pack that boots, plus a run on the device that saves what the files do not give (`DM_NVN_SHDUMP=<folder>` or `DM_GLSLC_CAPTURE=<folder>`), before its shader tables can be written. Until then a profile for it does not go into the repository (Farming Simulator's draft profile was taken out again for that reason); write down what you found instead.

| Kind | How it shows | Seen on |
|---|---|---|
| The shaders are in an archive format that has no reader | The split ends with `shaders: 0`, or with only the handful in `main` (`sources main 12`), and the survey's RomFS table is a few very large files of one extension with no known header magic. Look at the first bytes of the largest one: `head -c 16 <file> \| xxd` on the `--heads` folder is enough | Diablo III: 23 `.cpk` files of Blizzard's own format (magic `d4 c3 b2 a1`, not CRI's `CPK `). Crash Team Racing Nitro-Fueled was one: 401 `.pak` files of the Alchemy engine (magic `IGA\x1a`), until `shader_split.py` got a reader for them (`iga_shaders`: 1,933 shaders in `shaders_nx.pak`). A new reader is a file of its own, `packer/formats/ssr_<name>.py`, with the magics it claims and its scan, listed in `shader_readers.py` (its header has the contract). Farming Simulator before them |
| The game compiles its shaders while it runs | The survey lists a `GLSLC` module (`subsdk0`), `main` imports `glslcCompile`, and the split prints `[RED] main holds GLSL sources and imports glslcCompile, but there are no captured GLSLC outputs in …/glslc_capture` | Crash Team Racing Nitro-Fueled (5 GLSL sources in `main`). The Binding of Isaac: Afterbirth+ is the same with no warning line: its GLSL is in two NRO files and in `.vs` / `.fs` RomFS files, which the survey's rule does not count, so only the zero says so |
| No shader anywhere in the files | `shaders: 0 ()`, no `[RED]` line, and the pack step refuses: `[RED] the profile … has no shader in its shader_map.tsv, and does not say that the game has none` | The Binding of Isaac: Afterbirth+. Before taking a zero for this kind, rule out the two above |

What such a game needs, none of which was done for these three:

1. A provisional pack of the code alone (`pack_android.py … --no-shaders`), and an app built with the provisional profile. The game has to boot far enough with no shader library to hand its shaders to NVN.
2. A run on the device with the capture switch in the game's environment. `DM_NVN_SHDUMP=<folder>`: the host saves the control section and the code of every shader the game asks for that the library does not have (`crates/rt-vk-backend/src/diag/host/replay_shaders.rs`, `<key>.ctl` and `<key>.code`), which is every shader, wherever the game keeps it. `DM_GLSLC_CAPTURE=<folder>`: the host saves each output of the game's own GLSLC (`engine/host/hle_glslc.c`), for a game that compiles at run time.
3. The split again with those folders: it reads `nvn_shdump/` and `glslc_capture/` beside the RomFS (or `DM_NVN_SHDUMP_DIR` / `DM_GLSLC_CAPTURE`; `shader_split.py` `nvn_dumps`), and the map gets rows for them. A profile with `/glslc_capture/` rows is Fire Emblem: Three Houses' (`shader_groups … /glslc_capture/=runtime`): the PC builder refuses such a game unless the folder is given, and Build in the app runs the capture itself ([BUILDER.md](BUILDER.md#games-the-builder-refuses)). A dump holds only the shaders of the scenes that were played, so it is a start, not a full table; [04-graphics.md](../agents/04-graphics.md) uses it to find the container that was missed.

A stop inside a reader is a fourth case, and the usual one for an engine the tools do read: the message names the file and the reason. Two were met on My Time at Sandrock (Unity 2021.3.26f1) and are fixed. `no bundle has a Shader type tree of the same hash to borrow`: a Unity release whose stripped files need a layout in `packer/unityfs.py` `KNOWN_TREES`. Write it from that release's type tree (AssetRipper's TypeTreeDumps, `StructsDump/release/<version>.dump`), check it node for node, and check on the game that every Shader object reads to its exact end and that each blob's entries are all code or parameter entries. And a `[RED] <file>: error: … (its shaders are left out)` line: one object the reader could not take costs the whole file, so the count is too low rather than zero. Compare the count with what the engine's other games have.

## 4. The profile in the repository

```sh
mkdir games/<TITLE ID> && cp "$P"/*.tsv games/<TITLE ID>/
```

Then:

- In `game.tsv`, set `name` (the game's name), `ipa`, the `build` row's display version (the `?` after `v<version>`) and `shader_note`. Replace the header comments with what the profile is. Leave the shader keys and the tables as the tools wrote them: their bytes are in the shader library's stamp.
- Write the note, `games/<TITLE ID>/README.md`: Status, Tested on, Builds and Open, then shaders, memory and what was found on this game. Under its title, the line `<!-- games table row: sdk=<SDK> | engine=<engine> -->` gives the game's row in the games table ([games/README.md](../../games/README.md#games)); do not edit the table, `scripts/games_table.py` writes it.
- Write its smoke route, `games/<TITLE ID>/smoke.tsv`, from your run in [step 7](#7-test-on-the-device): the save it starts from, the presses that reach play, and the frame the game has presented by a given second ([The smoke route](profile-rules.md#the-smoke-route)), or a video of the run with its log for the maintainers to write it from.
- Check: `python packer/tests/test_docs.py` (every profile has a note and a row) and `bash scripts/check-profiles.sh`. Once the profile is committed, `python scripts/pr_ready.py` checks every rule a new profile meets ([The profile rules](profile-rules.md)) and says how to fix what it finds. For portable `.pnk` kits, verify container digests, `profile.bin` output, and capability gates with `pnk-check` or Mistel ([pnk-kits.md](pnk-kits.md)).
- A key that makes the game work rather than better is a core problem. The ledger in `packer/docs_patches.py` marks most of them
  `goal: host` (for example `core_preempt`). `gpu_timestamps segment` is the host's default, so a new profile needs no row for it. Keep the key in your profile
  for now, and open a "Core fix request" issue if none exists for it yet (ARCHITECTURE.md). `tex_flush_upload` and `tex_dirty_upload` are not
  needed on Android: the replay's texture follow takes the textures they took for every game (`DM_VK_TEX_FOLLOW`); a profile may still set them, and needs them when the GPU renders mips into such a texture that the CPU then reads or copies (the rule alone gives that texture no block-linear write-back: Tears of the Kingdom).

## 5. Pack

From the `.nup`, reusing the split's package:

```sh
python scripts/pack_android.py "<work dir>/<Name>.nup" --shader-pkg "<work dir>/split/pkg"
```

The first run translates every shader (Kirby: 47,099 shaders in 12.5 minutes on an M-series Mac). A later run with the same inputs reuses the library and takes seconds. Check the end of the log: `every one valid for spirv-val`, no `[RED]` line, and `copying the shader library into the pack: <n> of <n> MB` with `n` above 0.

## 6. A test app

The host reads each game's profile from the APK (`assets/profiles/<TITLE ID>.profile.bin`), so a new game needs an APK built with it. Build the Peanuts app under another id, so that it installs beside the release and leaves its saves alone: `-PnxAppId=<suffix>` makes it `dev.nxnative.android.<suffix>` (lower-case letters and digits), an app of its own with its own data.

```sh
cd app
export JAVA_HOME=<JDK 21> PATH=<env>/bin:$JAVA_HOME/bin:$PATH ANDROID_HOME=<Android SDK>
./gradlew apk -PnxApp=peanuts -PnxAppId=peanutstest -PnxLabel="Peanuts test" -PnxGames=<TITLE ID> -PnxPackEngine=fake
adb install -r out/nxnative-android-peanuts.apk          # dev.nxnative.android.peanutstest
```

`-PnxPackEngine=fake` leaves out the on-device packer, which needs its own stage (`scripts/ondevice-stage.sh`). The pack comes from step 5 instead. Add the other games you want in the same app to `-PnxGames` (comma-separated).

## 7. Test on the device

```sh
python scripts/push-pack.py "<work dir>/<TITLE ID>-work/android-pack" --game "<work dir>/<Name>.nup" --dest "/sdcard/Peanut Roms/<Name>"
```

In the test app:

1. Settings › Library: **Keys** (your `prod.keys`), **Firmware** (your firmware folder or `.zip`), and the **game folder** (`/sdcard/Peanut Roms`).
2. Install the companion, if there is one, from the catalog (eden-duo-companions), and check that its manifest's build IDs cover your build.
3. Start the game from the library. Play about 20 seconds past the title, on the system driver, then on Turnip (Settings › GPU driver): that checks the bring-up, not the pull request. The pull request's runs are on its head build, at the evidence tier it asks for ([new-game-pr.md](new-game-pr.md#device-evidence-in-two-tiers), Device evidence: Tier A a named phone and its log, Tier B 10 minutes of play on a named Turnip build for the release list), each with its full log and keys file ([08-new-game-pr.md](../agents/08-new-game-pr.md)).
4. Read the log: `/sdcard/Android/data/dev.nxnative.android.peanutstest/files/logs/<TITLE ID>-<time>.log` and its `.digest.txt` (or `python scripts/log_digest.py <log>`). Check the `[vk] driver:` line (Turnip is driver ID 18), `PN_BUILD_ID`, `shared font … firmware/fonts`, the `[nvn] frame` lines, `CRASH` and `[RED]`. The companion logs to logcat: `adb logcat -d | grep -E "mod_module|module_ready"` (want `module_ready=1 build_match=1`).
5. Screenshots: `adb exec-out screencap -p > top.png`, and for the second screen `adb exec-out screencap -d <physical display id> -p > bottom.png` (the ids are in `adb shell dumpsys display | grep uniqueId`, as `local:<id>`).
6. Collect the pipeline keys of each driver's run: `adb pull /sdcard/Android/data/dev.nxnative.android.peanutstest/files/temp/<TITLE ID>/vk_pipelines.keys keys-<driver>.keys` after each run (delete that folder before the first run, for a fresh cache). They go in the pull request as attachments ([new-game-pr.md](new-game-pr.md#prewarm-seed-first-launch-without-stutter), "Prewarm seed").
7. Measure each frame rate cap the profile offers: the median and slowest frame times and the game speed ([FPS-METHODS.md](FPS-METHODS.md)).
8. The session report: after a few minutes of play, `adb pull /sdcard/Android/data/dev.nxnative.android.peanutstest/files/reports/latest.txt` (or the quick menu's Peanuts tab › Session report › Export). It says how long and how smoothly the game ran, on which driver and with which settings; put it in the pull request's device evidence ([SESSION-REPORT.md](SESSION-REPORT.md)).
9. Force-stop the test app afterwards (`adb shell am force-stop dev.nxnative.android.peanutstest`). Never delete or overwrite a save folder.

## 8. The pull request

- Revert the local `build.gradle` line. A pull request brings source only: no pack, APK, `.nup`, log with game data, or key.
- Run the checks ([CONTRIBUTING.md](../../CONTRIBUTING.md#testing)): `scripts/pr_ready.py` (nothing to fix), `packer/tests/test_docs.py`, `test_android_games.py`, `test_android_gamefonts.py`, `test_android_gamelist.py`, `tests/*.py`, `engine/peanuts/profile/gen_runtime_profile.py check-all`, `scripts/check-profiles.sh`, then `scripts/check-publish.sh origin/dev` (and `pnk-check probe` / `mistel-cli` dry-run checks when exporting `.pnk` kits, see [pnk-kits.md](pnk-kits.md)).
- The Supported games table ([supported-games.md](../players/supported-games.md)) lists the games of `release/release-titles.txt`, the release's games. The maintainer adds a game to that list after our own device runs, never the pull request. It and the issue forms follow it on main by themselves (`.github/workflows/catalog.yml`), so never edit the table by hand. If the profile's name is in capitals, give the game's row in `release/games.tsv` the name players know.
- Attached: the keys files of each driver's run (no `vk_prewarm.bin`). In the profile: `shader_files.tsv`, with the full and targeted split times and that their tables match. In the note's Status: the frame times and game speed per cap.
- Only the game's own files: an engine change goes in its own pull request first. The one exception is a maintainer's migration, which moves a game's special case out of shared code into its profile in one change, with the label `migration` and an `Identical output:` line as proof ([CONTRIBUTING.md, Migrations](../../CONTRIBUTING.md#migrations)).
- Open it with the game form (add `?template=game.md` to the compare page's address). The description says what ran on which device and driver, the build ID from the log, the companion's state, and what was not tested (known issues).
