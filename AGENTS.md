# Peanuts Native: notes for agents

Peanuts Native runs Switch games natively on Android. It is not an emulator: the game's own ARM64 code runs on the
phone's CPU, rewritten only where the phone needs it (`dm/tools/patch_nso.py`). A host answers Horizon's SVCs and the
SDK's services (`dm/host`), NVN is replayed on Vulkan (`dm/gfx/vk_android`), and the game's shaders are translated on
the device (`dm/gfx/tools`). The app (`android/app`) builds a game from the player's own dump on the phone. On a
dual-screen handheld a companion for the game runs on the second screen (`dm/peanuts`, `dev.peanuts`).

The project lives at `github.com/igawa6/peanuts-native`. Pull requests go to `dev`; `main` moves only at a release.
`CLAUDE.md` links to this file. The contributor guide for people is [CONTRIBUTING.md](CONTRIBUTING.md).

## The repository

| Folder | What it holds |
|---|---|
| `android/app/src/main/java/dev/peanuts/app/` | the app's core: launcher, game activity, settings shell, the packer bridge |
| `android/app/src/main/java/dev/peanuts/<feature>/` | one package per feature: `build`, `local`, `online`, `ui` and the others |
| `android/app/src/main/res/` | every resource of the app and its look |
| `android/host`, `android/ondevice` | the game process's Android side, and the packer that runs on the phone |
| `dm/host` | the host core: loader, memory, SVCs, HLE services |
| `dm/gfx` | NVN on Vulkan, and the shader chain |
| `dm/peanuts` | the companion runtime, the importer, Peanuts Local, runtime profiles, shader reuse, the pack worker |
| `dm/games/<title ID>/` | each game's profile and its note; [dm/games/README.md](dm/games/README.md) has the keys and the games table |
| `dm/tools` | tools that agents and scripts call, with their tests (`dm/tools/tests`) |
| `dm/mods`, `dm/ios`, `dm/third_party` | mod libraries; `ios_metal.py`, which the shader chain imports; vendored code |
| `kits/` | the notes of every build kit and mod kit, and the signing key's public half |
| `release/` | the lists a release is made from: games, release titles, contributors, seed checksums, gate numbers |
| `scripts/` | every script a person runs: the PC packer (`peanuts-packer.*`), `pr_ready.py`, `check-publish.sh`, `kits.py` |
| `tests/` | the repository's tests; `dm/tools/tests` and `dm/host/tests` stay beside their code |
| `peanuts-docs/` | every doc: `players/`, `multiplayer/`, `development/`, `reference/`, `agents/`, `project/` |

`PEANUTS.md` is the status log: what was built and checked, by date. `VERSION` is the app's version.

**Modularization direction:** this layout is Stage 1. `dm/` stays where it is for now so `DMSH_VK_CHAIN` does not change
for players. Next (Stage 2) is decoupling shader/rewrite cache keys from repository paths, replacing internal
`Class.forName` reflection bridges across `dev.peanuts.*` with direct calls, and splitting `dm/` into `engine/`,
`games/`, `tools/packer/`, `third_party/`, and `app/`. Stage 3 introduces a unified Rust Cargo workspace under `crates/`
for shared `.pnk` v1 kit crates, a native Rust build engine, and a modular Rust runtime core with a Multi-GPU HAL
(`Turnip`, `Qualcomm`, `Mali`/`PanVK`, `Xclipse`), leading to a standalone `peanuts-kits` repository.

## Where to start

| Task | Read first |
|---|---|
| A crash, a hang, a `[RED]` line, a wrong picture, a player's issue | `python3 dm/tools/log_digest.py <log>`, then [the symptom index](peanuts-docs/agents/symptoms.md): search it for the text of the log. It leads to the [reference](peanuts-docs/reference/README.md) entry and the games it was found on |
| A run on the phone, its log, switches, saves | [TESTING.md](peanuts-docs/development/android/TESTING.md) |
| A game that does not reach its frame loop | [03-bringup.md](peanuts-docs/agents/03-bringup.md), then the symptom index |
| Rendering or shaders | [SHADERS.md](peanuts-docs/development/android/SHADERS.md), [04-graphics.md](peanuts-docs/agents/04-graphics.md) |
| One game, or a change to its profile | its note `dm/games/<title ID>/README.md`, then [dm/games/README.md](dm/games/README.md) |
| A new game | [NEW-GAME.md](peanuts-docs/development/NEW-GAME.md), and [08-new-game-pr.md](peanuts-docs/agents/08-new-game-pr.md) before the pull request |
| The app, packing, GPU drivers | [android/README.md](android/README.md) |
| Checking a change | [06-dev-loop.md](peanuts-docs/agents/06-dev-loop.md#checking-a-change-for-android) |
| Reviewing a pull request | [07-pr-review.md](peanuts-docs/agents/07-pr-review.md) |

## Rules

- **Only the player's own games.** The app takes a dump, keys and firmware from the player's own console; the
  repository holds none. Add nothing that asks for keys or games or says where to get them. Game files, keys, `.nup` files, packs, shader libraries and anything extracted from a game
  never go into a commit, an issue, a pull request or a chat; they stay in the game's work folder, outside the
  repository.
- **Find the cause, fix it there.** Find the faulting instruction, the value that went wrong and who wrote it, and the
  Horizon, NVN or Vulkan rule the host breaks. A stub, a skipped call, a clamp, a retry, a longer timeout or a key
  that turns a feature off is a workaround. Use one only when the cause cannot be fixed where it lies (the game's own
  code, a driver limit), and say so in the comment and the game note.
- **One rule for every game first.** Look for a change that holds for every game (Horizon, NVN or Vulkan semantics,
  what the binary or its SDK version show). A per-game rule (a profile key, a rewriter cut,
  a build-ID gate) only when nothing general can do it. Per-game values live in the profile, never as a title-ID
  branch in shared code. Driver differences key on what the driver reports (`driverID`, features), never its name.
  Speed, power, heat and memory count as much as correctness.
- **A profile change and an engine change never share a pull request.** The engine change lands first, off by
  default or behind a switch; the profile that takes it follows. A new default of a `DM_VK_*` switch that can change
  a game's look or timing ships as a default gate
  ([Default gates](peanuts-docs/development/development.md#default-gates)).
- **Per-build knowledge is keyed by the NSO build ID**: rewriter cuts and gates in the profile's `patches.py`, the
  SDK's in `dm/tools/sdk_patches.tsv`, host code that uses fixed addresses checks `module_t.build_id`. A fixed address
  never runs on a build it was not found in: carry it over with `dm/tools/nso_fnmap.py` and check it by disassembly.
- **The shader chain is one chain.** `DMSH_VK_CHAIN` (`dm/gfx/nvn/dmsh_chain_vk.h`) covers `DMSH_CHAIN`, so a change
  to any `dm/gfx/tools/dmsh_*` or `vk_android_*` file makes every phone translate every game again. Never touch one
  without the procedure in [CONTRIBUTING.md](CONTRIBUTING.md#the-shader-chain-is-one-thing-not-two): regenerate,
  compare the bytes, run `--header`. Check `python3 dm/gfx/tools/vk_android_build.py --digest` before and after any
  change that could reach the chain.
- **Some old names stay on purpose.** The application IDs `dev.nxnative.android[.<app>]` (updates, saves and
  permissions depend on them), the aliases `dev.nxnative.android.MainActivity` and `.FrontendLaunch` (the launcher
  icon and pinned shortcuts), preference keys such as `bananas_popped`, the `DM_*` switches, the kit format, and the
  native library names `libnx*`. Do not rename them. `dm/` also stays untouched in Stage 1 because `DMSH_CHAIN` hashes
  paths under `dm/`; it moves only after Stage 2 decouples cache keys from file paths.
- **Our code calls our code directly.** No new `Class.forName` or class-name strings between the app's own packages:
  the compiler then catches a rename.
- **Where a finding goes, once.** A fact about one game goes in its note, in its section, marked current or
  resolved. A general mechanism gets an entry in `peanuts-docs/reference/<subsystem>.md` (Symptom, Cause, Fix, Found
  on), then `python3 dm/tools/docs_symptoms.py`. A new game takes its profile, its note and its row in the games
  table. Link findings; do not repeat them. A new doc goes into its section of `peanuts-docs/`
  ([STYLE.md](peanuts-docs/STYLE.md)).
- **Scripts a person runs** live in `scripts/` and exit non-zero on an error; tools that only agents or scripts call
  live in `dm/tools`.
- **English everywhere**: docs, comments, log lines, script output, the app's text. A log line for something
  unimplemented or wrong starts with `[RED] `. Text that must match a game's own non-ASCII data is written as escapes.
- **No private data** in a committed file: no local paths, device serials, LAN or adb addresses, personal e-mail
  addresses. Use placeholders such as `<work dir>` and `<device ip>`.

## Checking a change

- The tests: `python3 -m unittest discover -s tests`, `DM_GAME=<title ID> python3 -m unittest discover -s dm/tools/tests`
  (it runs the app's JVM tests and the docs check), and `make -C dm/host/tests GAME=<title ID> run` for host code.
- Phone runs use a test app, never the release app `dev.nxnative.android.peanuts` and never a player's own install.
  About 20 s of play past the level load is enough ([Fast test runs](peanuts-docs/development/android/TESTING.md#fast-test-runs)).
  Run the system driver and a Turnip driver. Use a copied save, never the only one
  ([Saves](peanuts-docs/development/android/TESTING.md#saves)).
- Symbolicate a native crash before proposing a fix: `llvm-addr2line -f -C -e <unstripped libnxhost_<title ID>.so>
  <pc offset>`, from the exact build that wrote the log. The companion and `dm/peanuts` are linked into the host.
- Say what ran, on which device and driver, with numbers for speed, memory or heat, and what was not checked.

## Pull requests and commits

- One concern per branch, based on `dev` and rebased on it, never merged in. Open an issue first for a change over
  about 1,000 lines or a new device class.
- Source only: no binaries, no `.so`, APK, GPU driver, shader library or pack, no `dmsh_chain.lock` or chain header,
  nothing under `dm/third_party/` (a vendored change is a documented version bump).
- `python3 scripts/pr_ready.py` before a pull request; it exits 1 on what gets one sent back. `sh scripts/check-publish.sh`
  must print "clean" before any push. Run `sh scripts/install-hooks.sh` once in every clone.
- No AI attribution: no AI tool or vendor as author, committer, trailer or "Generated with" line. The author is the
  person who submits the change, on their `users.noreply.github.com` address.
- Commit and push only when asked.
