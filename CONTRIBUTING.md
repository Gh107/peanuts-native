# Contributing to Peanuts Native

Peanuts Native is built on [Banana Native](https://git.eden-emu.dev/moceure/BananaNative) and adds a second-screen
companion for dual-screen Android handhelds. It is no longer synced from Banana Native: it was detached on 2026-12-02
and is developed on its own from there, so no `PEANUTS` markers or upstream edit rows are needed, and the old ones were
taken out of the comments on 2026-12-18. Read `PEANUTS.md` at the repository root first. Where
Peanuts code hooked into the files that came from Banana Native is recorded in [hooks.md](peanuts-docs/development/hooks.md), and the
day-by-day status log of what's been built and verified on the Thor is [status-log.md](peanuts-docs/project/status-log.md).

Setting up: clone the repository and run `sh scripts/install-hooks.sh` once. The three large generated tables of the games that have
landed are not in the working tree; `python3 scripts/tables.py get` fetches them when a build, a kit or a test needs them
([tables.md](peanuts-docs/development/tables.md)). A clone of one commit is 220 MB on disk: [light-clone.md](peanuts-docs/development/light-clone.md).

## Reporting a problem

Game-specific problems, game kit updates, and kit-in-progress claims are tracked in
[peanuts-kits](https://github.com/davdxpx/peanuts-kits/issues/new/choose). Open an issue here in `peanuts-native` for
app, UI, setup, build-pipeline, desktop-builder-script, and shared engine/core problems: include what you tried to run,
how to reproduce it, and the run log.

- **The log.** Share it from the app ([Where is the game log?](peanuts-docs/players/troubleshooting/README.md#where-the-logs-are)). With `adb`, logs live under `/sdcard/Android/data/<app>/files/logs/`; for a native crash, include `adb logcat -d -b crash` ([peanuts-docs/development/android/TESTING.md](peanuts-docs/development/android/TESTING.md#7-send-the-log-back)).
- **A summary.** `python3 scripts/log_digest.py <log, folder of logs or zip>` prints about 50-80 lines with the device, GPU driver, stage reached, crash info, `[RED]` lines, HAL backend selection, and frame rate, stripping key-like lines.
- Inspect every file you attach before uploading it so no keys or private paths are included.

Questions, ideas, and device reports go in the **Question, device report or development topic** form.

## Where code goes

Follow the repository directory layout and subsystem boundaries:

- `crates/`: Rust Core workspace (`rt-config`, `rt-gpu-hal`, `rt-framegen`, `rt-companion`, `archives`, `shader-split`, `spv-passes`, `rewriter`, `golden`, `android-pack-jni`, `peanuts-pack`). Every new runtime, GPU HAL, frame-generation, companion, or packer subsystem belongs in Rust here rather than as a new C subsystem (enforced by `scripts/check_no_new_c_subsystems.py`).
- `engine/include/`: generated C99 ABI headers (`cbindgen`: `pn_engine_config.h`, `pn_gpu_hal.h`, `pn_framegen.h`, `pn_core_host_api.h`) bridging `crates/` into C/C++. Never edit these headers by hand; regenerate them from their crates.
- `engine/gfx/vk_android/`, `engine/gfx/nvn/`, `engine/host/`, `engine/peanuts/`: C/C++ runtime, Vulkan backend, multi-GPU HAL shims (`vka_hal.c`, `vka_shadow.c`, `vka_bcn_fallback.c`), companion host hooks (`PnCoreHostApi`), and on-device NSP/XCI importer. Hot-path Vulkan files read configuration through `rt-config` (`vka_rt_config.c` and `PnLiveControls` via `rt-vk-backend` `diag/host/ctl.rs`) with zero hot-path `getenv()` calls (enforced by `scripts/check_no_hotpath_env.py`).
- `app/`: Android launcher (`dev.peanuts.*`), JNI pack bridge (`PnkNative`, `RustPackBridge`, `RustPackCutover`), `.pnk` import and capability UI (`PnkImporter`, `PnkStore`, `KitFile`), `FrameGenSheet`, and standalone conformance runner (`ConformanceActivity`, `app/src/conformance/`). Internal `Class.forName("dev.peanuts.*")` or `Class.forName("dev.nxnative.*")` reflection is forbidden (enforced by `scripts/check_no_internal_reflection.py`).
- `games/`: per-game profiles (`game.tsv`, shader tables, `README.md`, `smoke.tsv`, optional `patches.py` / `patches.tsv`).
- `packer/`: shader chain tools (`dmsh_*.py`, `vk_android_*.py`), the container readers (`packer/formats/`), legacy Python fallback helpers, and packer tests.
- `tools/`: dev and diagnostic tools (`gpuprof.py`, `lint_python.py`, `android_replay.py`, docs gallery, …), none of them part of a build.
- `kits/`, `scripts/`, `tests/`, `release/`, `peanuts-docs/`: build/mod kit metadata and catalog, verification/CI tooling, unit/conformance/HAL tests, release data, and documentation.

Settings belong in typed configuration structs (`rt-config` / `env_switches.tsv` / `PnLiveControls` over `DM_CTL`), not ad-hoc `getenv()` calls in rendering or packing hot paths.

## The shader chain is one thing, not two

`packer/dmsh_*.py` (the translator half of the chain) and `packer/vk_android_*.py` (the Vulkan half)
are not independent: `DMSH_VK_CHAIN` covers `DMSH_CHAIN`, so a change to *either* moves `DMSH_VK_CHAIN` and forces
re-translation on every device. **Never change `vk_android_build.py`, `vk_android_spv.py`, `vk_android_delta.py`,
`vk_android_win.py`, `dmsh_abi_vk.h`, or any `dmsh_*` file without following the full procedure** in
[shader-chain.md](peanuts-docs/development/shader-chain.md). A pull request never changes `packer/dmsh_chain.lock` or the chain headers, and a
change to the translator or to a shader chain tool needs a **shader impact report** in the PR text: the same page says
how to make it.

## A new-game pull request

> [!NOTE]
> Game profiles and build kits are now managed in [peanuts-kits](https://github.com/davdxpx/peanuts-kits). Submit new
> game kits, game kit updates, and kit-in-progress claims there. The in-repository profile rules below remain for
> reference and for existing profiles already tracked in this repository.

A new-game pull request adds one game's profile and nothing else. Read [NEW-GAME.md](peanuts-docs/development/NEW-GAME.md) for the end-to-end steps and [ARCHITECTURE.md](peanuts-docs/project/ARCHITECTURE.md) for what a profile may contain: if a game only works with a key that hides a core problem (such as `core_preempt`), keep it for now, open a "Core fix request" issue if none exists, and link it in the pull request.

Before you open it:
- Base it on the `dev` branch, never on `main`. Rebase onto `dev`; do not merge `dev` into your branch.
- One game per pull request. Any engine change (host, renderer, rewriter, shader tool, crate, launcher, or shared table change: every file that is not the game's own profile, docs, or tests) goes in its own pull request first. If your profile depends on it, write `"Depends on: #<n>"` and keep the profile a draft until that PR lands.
- Touch only `games/<title ID>/` and the game's row in `games/README.md`.
- Switch 1 games only. A game that needs a network sign-in to reach play cannot be supported, since Peanuts is always offline.

Never in the pull request
- Binaries of any kind, `vk_prewarm.bin` included. Attach your runs' `.keys` files instead; we build the seed.
- `release/release-titles.txt`, `release/games.tsv`, `nxGames`, `readiness.tsv`, the Supported games tables, `games.json` or the issue forms. We add the game after our own device runs and credit you as its contributor.
- A file over 10 MB. If your shader tables are larger, open an issue first.
- Game files, keys, or anything extracted from a game.

What the pull request brings, each under its own heading in [new-game-pr.md](peanuts-docs/development/new-game-pr.md):

- [The profile](peanuts-docs/development/new-game-pr.md#the-profile): the rows of `game.tsv`, the shader tables as `shader_split.py` wrote them, and the note from the template.
- [Frame rate](peanuts-docs/development/new-game-pr.md#frame-rate): the frame rates the game can hold, each cap measured.
- [Prewarm seed](peanuts-docs/development/new-game-pr.md#prewarm-seed-first-launch-without-stutter): the `.keys` file of each driver's run, attached; never a `vk_prewarm.bin`.
- [Fast Prepare](peanuts-docs/development/new-game-pr.md#fast-prepare-targeted-shader-split): `shader_files.tsv`, with a full and a targeted split whose tables match.
- [Checks](peanuts-docs/development/new-game-pr.md#checks-paste-the-result-lines): `pr_ready.py`, `docs_patches.py`, the Python tests and the profile checks, with their result lines.
- [Device evidence](peanuts-docs/development/new-game-pr.md#device-evidence-in-two-tiers): Tier A to land as a profile, Tier B to be considered for the release list.

The three large tables (`shader_map.tsv`, `shader_pairs.tsv`, `pso_manifest.tsv`) go into `games/<title ID>/` with the profile, as the
split writes them. The tables of games already in the project are not in the working tree: `kits/tables/<title ID>.tsv` names them, and
`python3 scripts/tables.py get` fetches them. A maintainer sweeps landed tables out of the tree ([tables.md](peanuts-docs/development/tables.md)).
To change a table of such a game, put its current bytes into the folder and change them there:
`python3 scripts/tables.py get`, then `cp "$(python3 scripts/tables.py path <title ID> <name>)" games/<title ID>/ && chmod u+w games/<title ID>/<name>`
(or run the split again). Commit the file in `games/<title ID>/`; a maintainer sweeps it out after it lands. A branch from before the
sweep gets a modify/delete conflict on that file (`CONFLICT (modify/delete): ... deleted in ...`): keep the file with `git add games/<title ID>/<name>`, and never
accept the deletion, or the change is lost ([tables.md](peanuts-docs/development/tables.md#changing-a-table-of-a-game-already-in-the-project)).

## The profile rules

`python3 scripts/pr_ready.py` checks each rule a game profile is held to and says how to fix what it finds. The Game rules check
(`.github/workflows/game-lane.yml`) runs it on every pull request that touches a game. A new profile (no `game.tsv` at the merge-base)
meets every rule; a changed profile meets the rules of what the change touches. The rules, one row each: [profile-rules.md](peanuts-docs/development/profile-rules.md).
The first of them, no engine change in the same pull request as a profile change, has one exception: [Migrations](#migrations).

### The smoke route

`games/<title ID>/smoke.tsv` is the game's boot smoke test, the route the regression harness runs. Its rows, a phone's own
values, and what to attach when you have no route of your own: [profile-rules.md, The smoke route](peanuts-docs/development/profile-rules.md#the-smoke-route).

### The standard set on a phone

`scripts/device_smoke.py` runs the routes on an Android device over adb with two APKs of the app, the base of a pull request and its
head: [profile-rules.md, The standard set on a phone](peanuts-docs/development/profile-rules.md#the-standard-set-on-a-phone).

### The kit notes of a change

A pull request that changes a file a release game's build kit carries adds the kit's next version on top of
`kits/games/<title ID>.tsv`: [profile-rules.md, The kit notes of a change](peanuts-docs/development/profile-rules.md#the-kit-notes-of-a-change).

### Migrations

A maintainer migration moves a game-specific special case out of shared code into its game profile in one atomic change with proof of identical output. With the `migration` label and an `Identical output:` summary line explaining the comparison, `pr_ready.py` allows the combined engine-plus-profile diff.

## The game lane

A pull request that changes one game's files and nothing else (its folder, its kit notes, and the patches index
`docs_patches.py` writes) is in the game lane, `scripts/game_lane.py`. It gets the label `game-lane`, a review request to the accounts named in
the game's kit notes and the Game rules check ([the profile rules](#the-profile-rules)), and the maintainer lands the green ones once a day:
[game-lane.md](peanuts-docs/development/game-lane.md).

## Adding a supported game

Game profiles and build kits are now managed in [peanuts-kits](https://github.com/davdxpx/peanuts-kits). For a game that has no profile yet, [NEW-GAME.md](peanuts-docs/development/NEW-GAME.md) has the steps, commands and pitfalls end to end.
What a supported game means here, and the jobs it takes (getting the game running, its profile, its companion, and shaders that come
from no game file): [adding-a-game.md](peanuts-docs/development/adding-a-game.md).

## Fixing a bug

1. **Reproduce on device:** Test with both system drivers and Turnip (and note the active `rt-gpu-hal` backend, memory strategy, and simulation flags when reproducing Mali/Xclipse or fallback bugs).
2. **Read the log:** Pull `/sdcard/Android/data/<app>/files/logs/` (or `adb logcat -d -b crash`), check `[RED]` lines and `scripts/log_digest.py`, and search [peanuts-docs/agents/symptoms.md](peanuts-docs/agents/symptoms.md).
3. **Symbolicate crashes** with `llvm-addr2line` against the matching **unstripped** `libnxhost_<title ID>.so` (companion and engine runtime code link into the host binary) or unstripped `libpeanuts_pack.so` / `libnxlaunch.so`.
4. **Fix root causes, not symptoms:** Follow [AGENTS.md](AGENTS.md): trace the faulting instruction, NVN/Vulkan semantics, or HAL state violation before changing code. Any temporary workaround must be flagged explicitly.
5. **Place fixes cleanly:** Shared behavior belongs in `crates/` or core `engine/`; single-title behavior belongs in `games/<title ID>/patches.tsv` or `patches.py` keyed by build ID. Never add per-title `if` branches in shared runtime code.
6. **Verify on hardware:** Run on a real device (such as AYN Thor or a Mali/Xclipse handheld), verify logs, thermals/memory, and companion loading, and report exact test conditions.

## Testing

Run the relevant automated gates locally and report exact results in your PR:

1. **Rust Core & Architecture Guardrail Gate (`.github/workflows/rust-core.yml`):**
   ```
   python3 scripts/rust_core_gate.py --offline --check-publish origin/dev
   ```
   Runs `cargo test --manifest-path crates/Cargo.toml --workspace --offline --locked`, `cargo clippy ... -- -D warnings`, `scripts/check_no_hotpath_env.py`, `scripts/check_no_new_c_subsystems.py`, `scripts/check_c_density.py`, `scripts/check_driver_branches.py`, `packer/env_switches.py --check` and `packer/advanced_switches.py --check` (every switch the code or `rt-config` reads has its row and Advanced tier), `scripts/check_no_internal_reflection.py`, Rust/HAL/pack/conformance unit suites (`tests/test_conformance_hal.py`, `tests/test_conformance_apk.py`, `tests/test_mali_hal_shadow.py`, `tests/test_hal_rt_migration.py`, `tests/test_framegen_ui.py`, `tests/test_core_rt_fixes.py`, `tests/test_ctl.py`, `tests/test_rust_pack_bridge.py`, `tests/test_packservice_rust_cutover.py`, `tests/test_wp20_companion_and_rewrite.py`, `tests/test_pnk_importer.py`), LF line-ending verification, and `scripts/check-publish.sh`.
2. **Conformance APK (`.github/workflows/conformance-apk.yml`):**
   Builds the standalone `peanuts-conformance/2` test application (`-PnxApp=conformance`) exercising HAL backend detection, `ShadowBufferPool`, BCn software decoding, frame-generation pacing/layouts, and memory/thermal telemetry without requiring game files.
3. **Host C/C++ & Importer tests:**
   - Host tests (`engine/host/tests/`): `make -C engine/host/tests GAME=<id> run` and `make -C engine/gfx/tests GAME=<id> run` (no `-no-pie`, no ASan leak detection, no Linux-only flags such as `MAP_FIXED_NOREPLACE`).
   - Host tests against the Rust core: a test lists `$(RT_LIB)` as a prerequisite and links with `$(call RT_LINK,<names>)` (`engine/host/tests/Makefile`; cargo builds the Rust core's one static library, `librt_host.a`, for this computer, and the test gets `PN_HAS_RT_<NAME>=1` for the named parts as the Android host does). `make -C engine/host/tests rt-link` checks that all eight parts link and answer (`CLANG=gcc` where clang is missing, e.g. in WSL).
   - Importer tests (`engine/peanuts/import/tests/`): `cmake -S engine/peanuts/import -B build && cmake --build build`, then `./build/comp_test` and `python3 engine/peanuts/import/tests/comp_check.py` (with optional ASan instrumentation build for fuzzing/validation).
   - Companion runtime host test: `engine/peanuts/rt/test/rt_test.cpp` with `PEANUTS_RT_TEST` enabled.
4. **Python, JVM, and Docs suites:**
   ```
   DM_GAME=<id> python3 -m unittest discover -s packer/tests
   python3 scripts/docs_style.py origin/dev
   ```
   On JDK > 17, export `JDK_JAVAC_OPTIONS='--release 17'` so `-Xlint:all -Werror` JVM tests compile against Java 17 semantics.
5. **Device runs ([TESTING.md](peanuts-docs/development/android/TESTING.md)):**
   Run on a test package (`dev.peanuts.android.test`) across system drivers and Turnip ([Custom GPU drivers](app/README.md#custom-gpu-drivers)) using copied saves. State exact device, OS, drivers, games, and before/after measurements. Always state what was **not** tested on hardware.

## Coding conventions

- **New core/packer logic goes in Rust (`crates/`)** behind clean `cbindgen` headers (`engine/include/`) or JNI (`android-pack-jni`), never as new C subsystems (`check_no_new_c_subsystems.py`).
- **No hot-path `getenv()`**: every C/C++ file under `engine/gfx/` and `engine/host/` is checked deny-by-default (`check_no_hotpath_env.py`); pass options via `rt-config` / `PnEngineConfig` / `PnLiveControls`. A real exception (a test, a tool) needs an entry with its reason in `scripts/hotpath_env_allowlist.tsv` (at most 20).
- **No internal Java reflection** (`Class.forName("dev.peanuts.*")` or `"dev.nxnative.*"` is banned by `check_no_internal_reflection.py`).
- **Keep diffs minimal and focused:** do not reformat unrelated files; use LF line endings everywhere.
- **English everywhere** in code, comments, logs, docs, and commit messages, keeping `[RED] ` for unimplemented or broken runtime conditions.
- **No per-game branches in shared code:** keep game-specific configuration in `games/<title ID>/` or `.pnk` profiles.

## Commit and PR rules

- **Never commit game files, keys, `.nup`s, packs, shader libraries, or anything extracted from a game.** These stay
  with the game's own dump/work folder on the device or build machine, never in the repository, never attached to an
  issue or PR. Logs, screenshots, title IDs, build IDs, and offsets are fine. If you set up a pre-commit hook, have
  it refuse a commit touching a `.nup`, `.so`, `.lib`, an APK, `prod.keys`, or `title.keys` — belt-and-suspenders on
  top of the rule above, not a replacement for actually checking what you're staging.
- **Keep your game dump/work folder outside the repository and git-ignored**, and delete a title's folder once
  you're done with it rather than letting it accumulate — this is a disk-budget practice, not a licensing one, but it
  also makes "did I accidentally stage game data" much easier to answer by inspection (there's nothing there to
  stage).
- **One change per branch**, based on the stable `dev` branch and rebased on it, never merged in. `dev` carries the
  next release; `main` moves only at a release, so a pull request never targets `main`.
- **Commit messages** say what changed and why: the symptom, the cause, the fix, what was measured or checked on the
  device. No secrets, no local paths, no device serials, no personal identifiers in a committed file.
- **No binaries.** No `.so`, no APK, no GPU driver, no shader library, no prewarm seed, no pack. Everything is built
  from source.
- **Nothing under `third_party/`.** Vendored code is pinned at a version
  ([third_party/README.md](third_party/README.md)); describe the change you need and the maintainer applies
  it as a documented version bump.
- **Switches.** A new environment switch gets its row in `peanuts-docs/reference/env_switches.tsv`. A new default for a `DM_VK_*` switch
  that can change a game's look or timing ships as a default gate in that row, so every game keeps the default it was
  checked with until its profile's `baseline` takes the new one. A proven core fix of the replay, one that replaces the
  per-game rows that worked around it, with A/B runs on a phone across games, becomes the default for every game
  without a gate ([peanuts-docs/development/development.md, Default gates](peanuts-docs/development/development.md#default-gates)).
- **Where findings go.** A fact about one game goes in its note (`games/<id>/README.md`). A general mechanism gets
  an entry in `peanuts-docs/reference/<subsystem>.md` (Symptom, Cause, Fix, Found on), followed by
  `python3 packer/docs_symptoms.py`. A new game takes its profile and its note, whose games table row line gives its row in the games table
  ([games/README.md](games/README.md), which `scripts/games_table.py` writes: do not edit it).
- **The PR text.** Fill in the template: what and why, what was checked (tests, games, device, drivers), and which
  docs changed.
- **Say what you did not check.** If you only tested on the system driver, or only reached the title screen, say so.
- **Before opening a pull request**, run `python3 scripts/pr_ready.py` from a checkout of the branch (the base is the remote's `dev`;
  `--base <ref>` names another, `--body <file>` checks a stacked PR's description for `"Depends on: #<n>"`). It exits 1 on what gets a PR sent back:
  a base that is behind `dev` and conflicts with it, or is built on another PR's head without `"Depends on: #<n>"`, binaries and
  prewarm seeds, a file over about 10 MB or 200,000 rows, hand edits to generated or maintainer-owned files (the Supported games page, the contributors page, the credits in `README.md`,
  the game catalog, the release list, the issue forms, the chain lock and headers, `nxGames`, a profile's
  `readiness.tsv`), a new switch or an every-game change together with a game profile, profile faults (`recommend` rows without a comment citing
  `README.md` or `peanuts-docs/reference`, `build` rows with an empty or `?` display version, iOS-only or unknown `game.tsv` keys such as `pad_layout` and
  `zip_store .metallib`, 0-byte or headerless tables, a missing game note, or a note whose Status says it plays while Open still lists device checks),
  em or en dashes, middle dots and bullets in code, and CRLF line endings in `games/`. It also runs `check-publish.sh`
  and `packer/docs_patches.py --check`, warns about merge commits (a landing squashes them), every-game scope, size, C logic without a test, a missing docs entry
  and commit authors not on a `users.noreply.github.com` address, and ends with the checks no script can make (device runs on both drivers, gameplay,
  fps). When a branch touches shared code, it also prints a separate non-blocking impact analysis (also runnable on its own with `--impact`) that
  counts affected release and source-built profiles, suggests 1 game to regression-check, and asks you to post the regression findings in the PR after
  following through the changes; for a shader chain change, the per-game impact table of the games `scripts/vk_impact.py` measured
  (`--vk-work <its --work folder>`), or the command that measures them. A PR stacked on another runs it with `--base` set to that PR's head (and
  `--body` for its description). `--logs <log, folder or zip>` (repeatable; `--fetch` with `--body` also reads the attachments the body links to) checks the
  device runs against the evidence tiers (Device evidence, above): a new game's run log, no Turnip 27.0.0-R3, the build against the head, for Tier B a Turnip
  run of 10 minutes, and a `.keys` per driver.
- **Answer the `pr_ready.py` warnings too**, not only what it exits 1 on: a missing docs entry, C logic with no test
  touched and an every-game change without its regression run are what review sends back. Independent changes go in
  separate pull requests even when they share a game or a file, each with its own docs entry and evidence.

### Publishing rules (strict, checked before every push)

`scripts/check-publish.sh` must exit clean before anything is pushed to GitHub (`scripts/install-hooks.sh` installs `commit-msg` and `pre-push` hooks):

- **No AI attribution, ever.** Contributors author and verify their own commits under their own GitHub identity (`users.noreply.github.com` or personal git identity). No AI tool or vendor may appear as author, committer, `Co-Authored-By`, `Signed-off-by`, `Assisted-by`, or `"Generated with ..."` trailer anywhere in commits, PR bodies, code, or docs.
- **No private data.** No LAN IPs, adb-over-network addresses, local usernames, Windows/macOS home paths, assistant scratch paths, or hostnames. Use placeholders (`<work dir>`, `<your dump folder>`, `<device ip>`).

### Release prewarm inputs

A signed generic-host build takes its prewarm seeds from the directory `PN_PREWARM_SEEDS` names and checks them against
`release/prewarm-sha256.tsv`: [release-and-kits.md, Release prewarm inputs](peanuts-docs/development/release-and-kits.md#release-prewarm-inputs).

### Checks of a release APK

Release versioning, tags, hotfix branches, and preview channels are documented in [RELEASING.md](peanuts-docs/project/RELEASING.md).

The checks to run on the APK that is to be published, after it is built and signed (`check-min-api.py`, `test_android_api31.py`,
`check-apk-holes.py`): [release-and-kits.md, Checks of a release APK](peanuts-docs/development/release-and-kits.md#checks-of-a-release-apk).

### Build kits

Build kits and the `.pnk` v1 kit ecosystem are designed by [@davdxpx](https://github.com/davdxpx) ([BUILD-KITS.md](peanuts-docs/development/BUILD-KITS.md), [pnk-kits.md](peanuts-docs/development/pnk-kits.md)) under `GPL-3.0-only`.
In-app `.pnk` import (`PnkImporter`, `PnkStore`, `KitFile`) checks a kit against `davdxpx/pnk-crates` and maps its capability tier into
the launcher and `Profile.reload`.

`scripts/kits.py`'s commands: [BUILD-KITS.md, Making and checking kits](peanuts-docs/development/BUILD-KITS.md#making-and-checking-kits). The commands of a
release, in order, and a fix of a game's tables: [release-and-kits.md, Build kits](peanuts-docs/development/release-and-kits.md#build-kits).

A `.pnk` build kit is one file a player imports for one game, checked by the app's Rust library against
[pnk-crates](https://github.com/davdxpx/pnk-crates): [pnk-kits.md](peanuts-docs/development/pnk-kits.md).
Game kits and the searchable supported games list are maintained in [peanuts-kits](https://github.com/davdxpx/peanuts-kits).
A pull request never brings a `.pnk` file; a change to the kit code runs `tests/test_pnk_importer.py` with a JDK and cargo.

### The catalogue

A mod for **Get mods** is a file in `kits/catalog/<title ID>/` ([BUILD-KITS.md](peanuts-docs/development/BUILD-KITS.md#the-catalogue)), checked by `kits.py mods verify`.
What a mod needs to be listed: [release-and-kits.md, The catalogue](peanuts-docs/development/release-and-kits.md#the-catalogue).

## Using AI agents

You may use coding tools, AI ones included, to prepare a change — but you are its author, you answer for it, and
nothing in the repository or its history attributes it to a tool (see "Publishing rules" above). The checklist below
applies to every change however it was produced. See `AGENTS.md` for the compact, machine-facing version.

- **Keep host checks and device runs apart.** `cargo test` and `scripts/rust_core_gate.py` passing is not a device run; say which was run.
- **Commit scopes** name the area: `crates(rt-config): …`, `gfx(hal): …`, `packer: …`. A change to the core architecture updates
  [peanuts-docs/development/core/](peanuts-docs/development/core/README.md) in the same pull request.
- **Verify on a real device before reporting something done.** A build succeeding, or code compiling, is not
  evidence a title boots, a companion loads, or a fix works. Every claim in a status note or commit message should
  trace back to something actually run on the Thor (or another dual-screen handheld) and watched.
- **No game data, keys, or anything extracted from a game in a commit** — ever, regardless of how the commit was
  produced. Print key *names*, never values; describe a crash by address and symbol, never by pasting the game's own
  decompiled code or assets into a commit, issue, or chat log.
- **No shader libraries, packs, or `.nup` files get published**, anywhere, by anyone, agent or human — they're
  derived directly from someone's own game files (see [Your keys and games](README.md#your-keys-and-games) and the [FAQ](README.md#faq) in the README).
- **Keep diffs small and reviewable.** A large, speculative, multi-concern change is hard to verify and hard to
  review. Prefer several small, verified commits to one large unverified one.
- **Cite the evidence.** A log excerpt, a crash address with its symbolication, a frame-rate measurement, a
  screenshot filename — something a reviewer (human or otherwise) can check independently, not just a claim that it
  works.
- **Respect each upstream's own policy.** The Eden Duo companion runtime is maintained separately, as its own
  project with its own contribution policy; nothing from this repository is sent to it or to Eden. Changes meant for
  Banana Native go through its own repository and rules.

## Large changes

- **Agree on scope first:** open an issue before adding a new GPU backend/HAL strategy, a major crate boundary, or a PR exceeding ~1,000 lines. Large uncoordinated branches against an old `dev` create merge conflicts and delay review.
- **One concern per PR:** keep crate foundations, C runtime migrations, JNI bindings, `.pnk` UI, conformance tooling, and game profiles in separate or cleanly stacked PRs (`Depends on: #<n>`).
- **Multi-GPU HAL changes:** changes targeting non-Adreno GPUs (Mali, Xclipse, PowerVR) or GPU fallback strategies must include standalone `peanuts-conformance/2` evidence alongside `test_mali_hal_shadow.py` / `test_conformance_hal.py`. The pull request template also asks for the `overall:` line of `python3 scripts/testlab.py validate-report <report>` run on that report ([testlab.md](peanuts-docs/development/testlab.md#validate-tester-reports)).

## CI workflows and architecture guardrails

Pull requests are checked automatically across focused GitHub Actions workflows, enforcing core purity (no game-specific hacks inside shared runtime code) and maintainer-only protection over governance files via `.github/CODEOWNERS`:

| Workflow | Responsibility | Key checks |
|---|---|---|
| `.github/workflows/policy.yml` | Guards: Architecture guards | `rust_core_gate.py --ci guards`: `check_core_purity.py` (blocks mixing `games/` with `crates/`/`engine/`, blocks per-game core branches and baseline growth), `check_game_ids.py --new`, `check_copyright_headers.py`, `check_no_hotpath_env.py`, `check_no_new_c_subsystems.py` (no new C files, per-file line ceilings that may not grow), `check_c_density.py` (no packing into existing C lines), `check_driver_branches.py` (GPU driver checks only in the HAL), `check_shader_keys.py`, `check_crate_layers.py`, `check_no_working_name.py`, `check_no_internal_reflection.py`, `check_knowledge_ledger.py`, `check_function_ledger.py` (removed C functions and driver or switch branches: where to in Rust, or why gone), the switch tables, the guard tests, `check-publish.sh`, LF line endings |
| `.github/workflows/rust-core.yml` | Rust: Workspace, clippy and FFI tests; C headers under NDK clang | `rust_core_gate.py --ci rust`: rustfmt, `cargo test --workspace --locked`, `cargo clippy --all-targets -D warnings`, `check_rust_vendor.py`, the Rust core unit tests; NDK clang syntax checks of the generated C headers |
| `.github/workflows/conformance-apk.yml` | Android: Conformance APK | Builds standalone `dev.peanuts.android.conformance`, verifies via `check-apk-holes.py` and `aapt2` |
| `.github/workflows/peanuts.yml` | Tools: Tool tests, importer and profiles; What this pull request makes fail | `scripts/run_tool_tests.py` (every other `tests/test_*.py`; failures only with a row in `tests/known_failures.tsv`, which only shrinks), `engine/peanuts/import` CTest, profile checks, `scripts/pr_checks.sh` |
| `.github/workflows/game-lane.yml` | Games & Kits Lane | `pr_ready.py`, per-game `check-profiles.sh`, `kits.py equivalence`, automated `game-lane` labeling and author review requests |
| `.github/workflows/docs.yml` | Docs: Links, anchors and style | `packer/tests/test_docs.py` and `scripts/docs_style.py` |
| `.github/workflows/protected-files.yml` | Governance & Protected Paths | Rejects PRs modifying `.github/CODEOWNERS`, `.github/workflows/`, `LICENSE`, `VERSION`, `kits/signing-key.pub`, baselines, or guard scripts unless opened by `@davdxpx` or `@igawa6` |

## How changes get in

Every PR goes through maintainer review ([07-pr-review.md](peanuts-docs/agents/07-pr-review.md)), CI verification across the workflows above, and device validation before merging into `dev`. Merged changes ship in the next preview or release build.
