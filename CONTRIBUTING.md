# Contributing to Peanuts Native

Peanuts Native is a standalone native-execution and dual-screen runtime for Android handhelds. Start with [peanuts-docs/project/ARCHITECTURE.md](peanuts-docs/project/ARCHITECTURE.md) for the overall architecture, [peanuts-docs/development/core/README.md](peanuts-docs/development/core/README.md) for the Core Architecture Handbook (`crates/`), and [AGENTS.md](AGENTS.md) for the concise project rules.

## Reporting a problem

Open an issue with the form that fits the problem: include what you tried to run, how to reproduce it, and the run log.

- **The log.** Share it from the app ([Where is the game log?](peanuts-docs/players/troubleshooting/README.md#where-the-logs-are)). With `adb`, logs live under `/sdcard/Android/data/<app>/files/logs/`; for a native crash, include `adb logcat -d -b crash` ([peanuts-docs/development/android/TESTING.md](peanuts-docs/development/android/TESTING.md#7-send-the-log-back)).
- **A summary.** `python3 scripts/log_digest.py <log, folder of logs or zip>` prints about 50-80 lines with the device, GPU driver, stage reached, crash info, `[RED]` lines, HAL backend selection, and frame rate, stripping key-like lines.
- Inspect every file you attach before uploading it so no keys or private paths are included.

Questions, ideas, and device reports go in the **Question, device report or development topic** form.

## Where code goes

Follow the repository directory layout and subsystem boundaries:

- `crates/`: Rust Core workspace (`rt-config`, `rt-gpu-hal`, `rt-framegen`, `rt-companion`, `archives`, `shader-split`, `spv-passes`, `rewriter`, `golden`, `android-pack-jni`, `peanuts-pack`). Every new runtime, GPU HAL, frame-generation, companion, or packer subsystem belongs in Rust here rather than as a new C subsystem (enforced by `scripts/check_no_new_c_subsystems.py`).
- `engine/include/`: generated C99 ABI headers (`cbindgen`: `pn_engine_config.h`, `pn_gpu_hal.h`, `pn_framegen.h`, `pn_core_host_api.h`) bridging `crates/` into C/C++. Never edit these headers by hand; regenerate them from their crates.
- `engine/gfx/vk_android/`, `engine/gfx/nvn/`, `engine/host/`, `engine/peanuts/`: C/C++ runtime, Vulkan backend, multi-GPU HAL shims (`vka_hal.c`, `vka_shadow.c`, `vka_bcn_fallback.c`, `vka_conformance.c`), companion host hooks (`PnCoreHostApi`), and on-device NSP/XCI importer. Hot-path Vulkan files read configuration through `rt-config` (`vka_rt_config.c` and `PnLiveControls` via `vka_ctl.c`) with zero hot-path `getenv()` calls (enforced by `scripts/check_no_hotpath_env.py`).
- `app/`: Android launcher (`dev.peanuts.*`), JNI pack bridge (`PnkNative`, `RustPackBridge`, `RustPackCutover`), `.pnk` import and capability UI (`PnkImporter`, `PnkStore`, `PnkCapabilitySheet`), `FrameGenSheet`, and standalone conformance runner (`ConformanceActivity`, `app/src/conformance/`). Internal `Class.forName("dev.peanuts.*")` or `Class.forName("dev.nxnative.*")` reflection is forbidden (enforced by `scripts/check_no_internal_reflection.py`).
- `games/`: per-game profiles (`game.tsv`, shader tables, `README.md`, `smoke.tsv`, optional `patches.py` / `patches.tsv`).
- `packer/`: shader chain tools (`dmsh_*.py`, `vk_android_*.py`), legacy Python fallback helpers, docs generators, and packer tests.
- `kits/`, `scripts/`, `tests/`, `release/`, `peanuts-docs/`: build/mod kit metadata and catalog, verification/CI tooling, unit/conformance/HAL tests, release data, and documentation.

Settings belong in typed configuration structs (`rt-config` / `env_switches.tsv` / `PnLiveControls` over `DM_CTL`), not ad-hoc `getenv()` calls in rendering or packing hot paths.

## The shader chain is one thing, not two

`packer/dmsh_*.py` (the translator chain) and `packer/vk_android_*.py` (the Android Vulkan chain) are coupled: `DMSH_VK_CHAIN` covers `DMSH_CHAIN`, so changing either moves `DMSH_VK_CHAIN` and forces re-translation on every device. **Never change `vk_android_build.py`, `vk_android_spv.py`, `vk_android_delta.py`, `vk_android_win.py`, `dmsh_abi_vk.h`, or any `dmsh_*` file without following the full procedure below**: regenerate the chain header with the tools' own commands (never hand-edit the `#define`s), then run a full build against a known game and byte-compare it against the previous library version. A `vk_android_same.tsv` row needs an evidence string naming the actual build and actual byte comparison performed ("by inspection" is not evidence). If you cannot run the byte comparison yet, leave the row out.

The procedure once the chain has moved, in order:

1. `python3 packer/tool_lock.py --update-lock` regenerates `dmsh_chain.lock` if a translator-chain input moved.
2. `python3 packer/dmsh_chain.py --header` regenerates `DMSH_CHAIN` from the lock file.
3. `python3 packer/vk_android_build.py --header` regenerates `engine/gfx/nvn/dmsh_chain_vk.h` (`DMSH_VK_CHAIN`, `DMSH_VK_ABI`).
4. Check whether `DMSH_VK_ABI` also moved. With the same ABI, an installed device's old library keeps playing while `ShaderLibs` runs delta translation in the background. A moved ABI means old libraries do not play and every device needs a full rebuild.
5. Build a known game with the new tools and byte-compare its `dmsh_vk.lib` against the previous version's library for the same game. Byte-identical: add a `vk_android_same.tsv` row with the evidence above. Different: no row.
6. `python3 packer/vk_android_build.py --check <rebuilt dmsh_vk.lib>` as a sanity gate.

A contributor pull request never edits `packer/dmsh_chain.lock` or the generated chain headers (`engine/gfx/nvn/dmsh_chain.h`, `dmsh_chain_vk.h`): the maintainer regenerates them when landing chain updates. Say which games' shaders your change affects, with evidence: a change to the translator or a shader-chain tool (`third_party/ryujinx`, `packer/dmsh_*`, `vk_android_*`) requires a **shader impact report** in the PR text (`scripts/vk_impact.py <base>..HEAD --game <dump or .nup> --work <work dir outside repo> --every 25`, plus `pr_ready.py --impact --vk-work <work dir>`). If old games' entries differ, note that the PR ships as an opt-in shader update. A new-game PR brings that game's profile tables, not a library.

## A new-game pull request

A new-game pull request adds one game's profile and nothing else. Read [NEW-GAME.md](peanuts-docs/development/NEW-GAME.md) for the end-to-end steps and [ARCHITECTURE.md](peanuts-docs/project/ARCHITECTURE.md) for what a profile may contain: if a game only works with a key that hides a core problem (such as `core_preempt`), keep it for now, open a "Core fix request" issue if none exists, and link it in the pull request.

Before you open it:
- Base it on the `dev` branch, never on `main`. Rebase onto `dev`; do not merge `dev` into your branch.
- One game per pull request. Any engine change (host, renderer, rewriter, shader tool, crate, launcher, or shared table change: every file that is not the game's own profile, docs, or tests) goes in its own pull request first. If your profile depends on it, write `"Depends on: #<n>"` and keep the profile a draft until that PR lands.
- Touch only `games/<title ID>/` and the game's row in `games/README.md`.
- Offline-playable Switch titles only. A game that requires network sign-in to reach gameplay cannot be supported.

Never in the pull request:
- Binaries of any kind, including `vk_prewarm.bin`. Attach your runs' `.keys` files to the PR instead; maintainers build the seed.
- Edits to `release/release-titles.txt`, `release/games.tsv`, `nxGames`, `readiness.tsv`, Supported games tables, `games.json`, or issue forms. Maintainers update release lists after device verification and credit you as contributor.
- Any file over 10 MB. Open an issue first if shader tables exceed that limit.
- Game dumps, keys, packs, `.nup` files, or anything extracted from a game.

The profile:
- `game.tsv`: `name`, one `build` row per known version with its display version filled in, `package` equal to the highest `build`, and `shader_note`. Only keys Android reads: no `pad_layout` and no `zip_store .metallib`.
- Shader tables formatted as `shader_split.py` wrote them, with LF line endings.
- Every `recommend` row requires a comment above it naming the note section or `peanuts-docs/reference` page where the setting was verified.
- Game note (`games/<title ID>/README.md`) sections: `Status`, `Tested on`, `Builds`, and `Open`. `Status` states only what was run, `Open` lists what was not, and they must not disagree. Memory values you have not measured keep the `# guess` comment until measured; `pr_ready.py` warns while `# guess` markers remain.

Frame rate:
- Give the game the frame rates it can hold with the method that fits its engine ([FPS-METHODS.md](peanuts-docs/development/FPS-METHODS.md), `sh scripts/fps-survey.sh`): test whether movement steps by elapsed time or counts frames, and choose display pacing, an engine limiter, FPSLocker Warehouse rows, timing plan, or `FRAME_STEP` accordingly.
- Measure every cap the profile offers: median and slowest frame times plus game speed (10 game seconds take 10 s). Do not offer unmeasured caps, or mark them experimental (`fps_limit_present 1`) and list them under `Open`.
- The default cap (`fps_limit` or `fps_target`) must be measured.
- Do not edit `packer/tests/test_android_frame_rate_games.py` in game PRs; release caps are pinned separately.

Prewarm seed (first launch without stutter):
- Runs write pipeline keys to `/sdcard/Android/data/<app package>/files/temp/<title ID>/vk_pipelines.keys` beside that driver's pipeline cache. Copy it out (`adb pull`) after each driver's run and name it after the driver.
- Start from a fresh cache: delete `temp/<title ID>` before running, then play startup, menus, and real gameplay. Attach each driver's `.keys` file to the pull request.
- Never commit `vk_prewarm.bin`. Maintainers build the seed from your keys (`python3 packer/vk_prewarm.py seed <title ID> <keys files>`).

Fast Prepare (targeted shader split):
- Add `shader_files.tsv` so on-device Prepare scans only game files that hold shaders: run one full split with `DM_SPLIT_FILES=games/<title ID>/shader_files.tsv` ([SHADERS.md](peanuts-docs/development/android/SHADERS.md)), then run `DM_SPLIT_TARGETED=1` into a separate folder and confirm `shader_map.tsv`, `shader_facts.tsv`, `shader_pairs.tsv`, and `pso_pairs.tsv` match the full split. Include both timings in the PR.
- If a game with multiple builds has pairs only present in some builds, list optional pairs in `pso_pairs_optional.tsv`.
- If all shaders compile at runtime, explain this in the note and provide runtime shader capture counts (and `capture_keys` if an empty save waits on a screen).

Checks (paste the output lines into the PR):
- `python3 scripts/pr_ready.py` with nothing left to fix ([The profile rules](#the-profile-rules)).
- `python3 packer/docs_patches.py`, committing any updated patch index output.
- For profiles with `shader_files.tsv`: full vs targeted split times and confirmation that all tables match.
- `python3 -m unittest discover -s packer/tests`: report counts at your PR head and at its merge-base.
- On a JDK newer than 17, pass `JDK_JAVAC_OPTIONS='--release 17'` when running JVM tests (`-Xlint:all -Werror` targets Java 17).
- `bash scripts/check-profiles.sh <title ID>`, `python3 engine/peanuts/profile/gen_runtime_profile.py check-all`. A new scalar runtime profile key also requires updating the schema/generator (`gen_runtime_profile.py c-regions --write` and `sh scripts/check-runtime-profile.sh`).

Device evidence, in two tiers:
- Tier A (source-only profile landing): a named device (model, SoC, RAM, Android version), exact GPU driver and version, a full run log attached, and what scenes were played.
- Tier B (release list consideration): an Adreno phone (12 GB RAM recommended; lower RAM is fine when verified without low-memory kills) running a named Turnip driver (not 27.0.0-R3) for at least 10 minutes past the opening scene, with full log, `.keys` per driver, memory peak, median/worst frame times, and 10 s game-clock verification per offered cap. Runs solely in menus or solely on Mali/Xclipse/PowerVR do not qualify a title for the Adreno release list, though conformance and HAL reports on those GPUs are welcome alongside Tier A/B evidence.
- Always state explicitly what was not checked.

## The profile rules

`python3 scripts/pr_ready.py` enforces each rule below. The game-lane workflow (`.github/workflows/game-lane.yml`) runs it on every PR that touches a game profile.

| Rule | Applies to |
|---|---|
| No engine change in the same PR: only files under `games/<title ID>/`, `kits/games/<title ID>.tsv`, matching rows in `release/game-ids-allowlist.tsv` / `release/aspect-tested.tsv`, matching `OPTION_LEDGER` / `PATCH_LEDGER` entries in `packer/docs_patches.py`, docs (`.md`), or tests. A new shader-split reader keyed on its own file magic (`packer/ssr_<name>.py` + `shader_readers.py`) may stay beside its profile with a warning. Maintainer migrations carry the `migration` label ([Migrations](#migrations)). | Every profile change |
| `game.tsv`: only Android-supported keys, display version on every `build` row, every `recommend` row commented with its note section or `peanuts-docs/reference` page | New profiles and added rows |
| `package` equals the highest `build` | New profiles and `game.tsv` edits |
| Required `name`, `build`, `package`, and `shader_note` rows | New profiles |
| Frame-rate rows (`fps_limit`, `fps_target`, `fps_modes`, `fps_limit_present`, `fps_steps`, `fpslocker`) backed by measured frame times in the note | New profiles and edits adding frame-rate rows |
| Tables match tool format: `#` header line, non-empty, LF endings | Every touched table |
| `shader_files.tsv` (Fast Prepare), unless all shaders are captured at runtime | New profiles |
| `smoke.tsv` smoke route ([below](#the-smoke-route)) | New profiles and changed routes |
| Game note sections `Status`, `Tested on`, `Builds`, and `Open` consistent with what was tested | New profiles and changed notes |
| Matching row in `games/README.md` | New profiles |
| Valid Switch title ID and only one game touched per PR | New profiles |
| Release-game kit table edits add the next version row ([below](#the-kit-notes-of-a-change)) | Changes to release games |
| No binaries (`vk_prewarm.bin`, `.so`, APKs, etc.) | Every change |

### The smoke route

`games/<title ID>/smoke.tsv` defines the automated boot smoke route ([peanuts-docs/development/development.md](peanuts-docs/development/development.md#the-regression-harness)) using `key <TAB> value` rows under a `#` comment:

```
# Fresh save through the title and file select into the first course.
save	new
keys	f600:A,f900:A
secs	90
reach	2400@60
window	45	15
shots	50,58
```

`save` selects the starting save (`new` for empty). `keys` specifies `DM_KEYS` inputs (`f<frame>:<button>` by presented frame). `reach <frame>@<seconds>` asserts `[nvn] frame <n>` progress by that timestamp. Optional phone-specific overrides use `android_save`, `android_keys`, `android_secs`, `android_reach`, `android_window`, `android_shots`, and `android_hang`. If you do not yet have a `smoke.tsv`, record a video showing your button presses together with the full log so maintainers can write the route.

For legacy routes recorded on older builds that double-counted presented frames (before #2462), run `python3 scripts/smoke_halve.py --write games/<title ID>/smoke.tsv` once (it marks the file so it is never halved twice).

### The standard set on a phone

`scripts/device_smoke.py` runs smoke routes on an Android device over `adb` comparing baseline and candidate APKs in `ABBA` order to control for thermal throttling:

```
python3 scripts/device_smoke.py run --package <test app id> --baseline base.apk --candidate head.apk \
    --games 0100152000022000 --build-dir <device folder with <title ID>/<the .nup>> --saves <folder with <title ID>/<save name>/>
```

Use a dedicated test app package (such as `dev.nxnative.android.test.peanuts`) already configured with keys and firmware, and a copied save folder rather than personal save data. Attach the generated `report.md` (`Tested on:` summary block) to the PR.

### The kit notes of a change

A release game's build kit carries every file in `games/<title ID>/` except `README.md`, `.py` files, `mod_ports/`, and prewarm binaries (`kits.py kit_files`). A PR modifying kit files adds a new version row in `kits/games/<title ID>.tsv` ([BUILD-KITS.md, The versions](peanuts-docs/development/BUILD-KITS.md#the-versions)) via `python3 scripts/kits.py next --only <title ID>` with a player-facing changelog sentence, author GitHub logins, and the PR number once opened.

### Migrations

A maintainer migration moves a game-specific special case out of shared code into its game profile in one atomic change with proof of identical output. With the `migration` label and an `Identical output:` summary line explaining the comparison, `pr_ready.py` allows the combined engine-plus-profile diff.

## The game lane

Pull requests touching only one game's profile, kit notes, `games/README.md` row, and `docs_patches.py` patch index enter the automated `game-lane` (`.github/workflows/game-lane.yml`, `scripts/game_lane.py`):

- Open the PR with `?template=game.md` and attach device, OS, driver, build ID, play summary, frame times, and peak memory.
- CI checks [the profile rules](#the-profile-rules), `scripts/check-profiles.sh`, `kits.py equivalence`, and `packer/tests/test_docs.py`.
- Maintainers batch-verify and merge green game-lane PRs via `python3 scripts/game_lane.py batch`.

## Adding a supported game

See [NEW-GAME.md](peanuts-docs/development/NEW-GAME.md) for the step-by-step bring-up workflow. Getting a title running cleanly separates host bugs from profile configuration:

1. **Get the game running in the host:** Fix Horizon/NVN/Vulkan bugs where they occur in the core runtime (`engine/` or `crates/`). Never hack around host or GPU driver bugs inside `engine/peanuts/` companion code.
2. **Make the title profile accurate:** Populate `games/<title ID>/game.tsv` (`name`, `build` rows with `main`/`subsdk0`/`sdk` build IDs, `package`, and shader tables from `shader_split.py` / `crates/shader-split`). Verify the logged `module_t.build_id` matches your targeted `build` row.
3. **Match or install a companion:** Dual-screen companions run through `crates/rt-companion` (`PnCoreHostApi` v1) and `engine/peanuts/`. Check manifest `build_ids` against the game's `build` row.
4. **Capture runtime-compiled shaders when needed:** Engines that compile shaders via GLSLC at runtime instead of storing them in game archives (such as Fire Emblem: Three Houses or The Binding of Isaac: Afterbirth+) require `dev.peanuts.build.RuntimeShaders` capture during pack creation ([peanuts-docs/reference/shaders.md](peanuts-docs/reference/shaders.md)).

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
   Runs `cargo test --manifest-path crates/Cargo.toml --workspace --offline --locked`, `cargo clippy ... -- -D warnings`, `scripts/check_no_hotpath_env.py`, `scripts/check_no_new_c_subsystems.py`, `scripts/check_no_internal_reflection.py`, Rust/HAL/pack/conformance unit suites (`tests/test_conformance_hal.py`, `tests/test_conformance_apk.py`, `tests/test_mali_hal_shadow.py`, `tests/test_hal_rt_migration.py`, `tests/test_framegen_ui.py`, `tests/test_core_rt_fixes.py`, `tests/test_ctl.py`, `tests/test_rust_pack_bridge.py`, `tests/test_packservice_rust_cutover.py`, `tests/test_wp20_companion_and_rewrite.py`, `tests/test_pnk_importer.py`), LF line-ending verification, and `scripts/check-publish.sh`.
2. **Conformance APK (`.github/workflows/conformance-apk.yml`):**
   Builds the standalone `peanuts-conformance/2` test application (`-PnxApp=conformance`) exercising HAL backend detection, `ShadowBufferPool`, BCn software decoding, frame-generation pacing/layouts, and memory/thermal telemetry without requiring game files.
3. **Host C/C++ & Importer tests:**
   - Host tests (`engine/host/tests/`): `make -C engine/host/tests GAME=<id> run` and `make -C engine/gfx/tests GAME=<id> run` (no `-no-pie`, no ASan leak detection, no Linux-only flags such as `MAP_FIXED_NOREPLACE`).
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
- **No hot-path `getenv()`** in migrated Vulkan/runtime C files (`check_no_hotpath_env.py`); pass options via `rt-config` / `PnEngineConfig` / `PnLiveControls`.
- **No internal Java reflection** (`Class.forName("dev.peanuts.*")` or `"dev.nxnative.*"` is banned by `check_no_internal_reflection.py`).
- **Keep diffs minimal and focused:** do not reformat unrelated files; use LF line endings everywhere.
- **English everywhere** in code, comments, logs, docs, and commit messages, keeping `[RED] ` for unimplemented or broken runtime conditions.
- **No per-game branches in shared code:** keep game-specific configuration in `games/<title ID>/` or `.pnk` profiles.

## Commit and PR rules

- **Never commit game data, keys, packs, `.nup`s, shader libraries, or extracted assets.** Keep work directories outside the repository and git-ignored.
- **One logical change per branch / atomic commit series**, rebased onto `dev` (never merge `dev` back into feature branches; never target `main`).
- **Commit messages** follow repository scope conventions (e.g. `crates(rt-config): ...`, `gfx(hal): ...`, `app(ui): ...`, `docs: ...`) and state what changed and why, plus verification scope. Zero secrets, local paths, device serials, or personal data.
- **No binaries** (`.so`, `.apk`, `.lib`, `.vk_prewarm.bin`). Everything ships as source.
- **Nothing under `third_party/`** without an agreed, documented upstream version bump ([third_party/README.md](third_party/README.md)).
- **Environment switches and typed config keys:** every `DM_*` / `PN_*` switch must be registered in `peanuts-docs/reference/env_switches.tsv` with its `rt-config` field/default gate ([peanuts-docs/development/development.md](peanuts-docs/development/development.md#default-gates)).
- **Findings and docs:** single-game notes live in `games/<title ID>/README.md`; subsystem mechanisms go in `peanuts-docs/reference/<subsystem>.md` (`Symptom`, `Cause`, `Fix`, `Found on`) followed by `python3 packer/docs_symptoms.py`; core architecture changes update [peanuts-docs/development/core/](peanuts-docs/development/core/README.md).
- **Pre-PR self-check:** run `python3 scripts/pr_ready.py` (with `--base <parent>` for stacked PRs and `"Depends on: #<n>"` in the PR body), `python3 scripts/rust_core_gate.py --offline --check-publish <base>`, and `python3 scripts/docs_style.py <base>`. Fix errors and address warnings (missing docs, untested C/Rust changes, regression runs) before requesting review.

### Publishing rules (strict, checked before every push)

`scripts/check-publish.sh` must exit clean before anything is pushed to GitHub (`scripts/install-hooks.sh` installs `commit-msg` and `pre-push` hooks):

- **No AI attribution, ever.** Contributors author and verify their own commits under their own GitHub identity (`users.noreply.github.com` or personal git identity). No AI tool or vendor may appear as author, committer, `Co-Authored-By`, `Signed-off-by`, `Assisted-by`, or `"Generated with ..."` trailer anywhere in commits, PR bodies, code, or docs.
- **No private data.** No LAN IPs, adb-over-network addresses, local usernames, Windows/macOS home paths, assistant scratch paths, or hostnames. Use placeholders (`<work dir>`, `<your dump folder>`, `<device ip>`).

### Release prewarm inputs

For a signed generic-host build, set `PN_PREWARM_SEEDS` to a directory containing `<title ID>.seed` for each title listed in `release/prewarm-sha256.tsv`. Builds validate SHA-256 digests against that table; development builds capture pipelines locally when seeds are absent.

### Checks of a release APK

Release versioning, tags, hotfix branches, and preview channels are documented in [RELEASING.md](peanuts-docs/project/RELEASING.md). Run after building and signing a release APK:

- `ANDROID_HOME=<Android SDK> python3 scripts/check-min-api.py <apk>` (`nothing newer than API 33`).
- `ANDROID_HOME=<Android SDK> python3 packer/tests/test_android_api31.py` (`minSdk 31` guards, zero `NewApi` / `InlinedApi` lint failures).
- `python3 scripts/check-apk-holes.py <apk>` (`no holes`).

### Build kits

Build kits and the `.pnk` v1 kit ecosystem are designed by [@davdxpx](https://github.com/davdxpx) ([BUILD-KITS.md](peanuts-docs/development/BUILD-KITS.md), [pnk-kits.md](peanuts-docs/development/pnk-kits.md)) under `GPL-3.0-only` licensing:

- Remote release APKs (`-PnxKits=remote`) fetch game build kits (`kits-<major>.<minor>`) rather than bundling every profile table into the APK; kits carry data and `.pnk` manifests, while executable APK/native binaries stay in signed releases.
- `scripts/kits.py` provides `build`, `verify --twice`, `equivalence`, `diff`, `install`, `next`, `stamp`, `history`, `published`, `merge`, `keygen`, and `sign`.
- Release flow from the release tree:
  ```
  python3 scripts/kits.py next
  python3 scripts/kits.py build --version <version>
  python3 scripts/kits.py stamp
  PN_KITS_KEY=<private key file> scripts/release-kits.sh <version> [--dry-run]
  ```
- In-app `.pnk` import (`PnkImporter`, `PnkStore`, `PnkCapabilitySheet`) validates archives against `davdxpx/pnk-crates` (`GPL-3.0-only`) and maps capability tiers safely into the launcher and `Profile.reload`.

### The catalogue

Community mods for **Get mods** live in `kits/catalog/<title ID>/` ([BUILD-KITS.md](peanuts-docs/development/BUILD-KITS.md#the-catalogue)) and are checked by `python3 scripts/kits.py mods verify`:

1. Only mods whose authors allow redistribution; no paid mods or redistributed copyrighted game content.
2. Link directly to the author's own download page; no unauthorized mirrors.
3. Mark `works` or `port` only after real-device verification naming the exact versions tested; otherwise mark `untested`.
4. Code-bearing mods (`build`) require a verified device run and clear explanation in the PR.
5. Author removal requests are honored immediately.

## Contributor responsibility and local tooling

Whatever local tools or generators you use while developing, you are the sole author responsible for correctness, licensing (`GPL-3.0-only`), and verification of your pull request (see [Publishing rules](#publishing-rules-strict-checked-before-every-push)) and should start from [the PR template](.github/pull_request_template.md). Keep these non-negotiable standards:

- **Never claim hardware verification you did not run:** compiling on desktop is not device testing. Clearly separate desktop unit/lint verification (`cargo test`, `rust_core_gate.py`) from real-device verification on Android hardware.
- **No game assets, keys, packs, or `.nup` files** anywhere in git history, attachments, or logs.
- **Keep diffs minimal, atomic, and reviewable:** prefer clean, stacked, independently compilable commits over monolithic changes.
- **Respect external project boundaries:** the companion runtime and external companion repositories maintain their own contribution workflows and remain cleanly decoupled behind `PnCoreHostApi`.

## Large changes

- **Agree on scope first:** open an issue before adding a new GPU backend/HAL strategy, a major crate boundary, or a PR exceeding ~1,000 lines. Large uncoordinated branches against an old `dev` create merge conflicts and delay review.
- **One concern per PR:** keep crate foundations, C runtime migrations, JNI bindings, `.pnk` UI, conformance tooling, and game profiles in separate or cleanly stacked PRs (`Depends on: #<n>`).
- **Multi-GPU HAL changes:** changes targeting non-Adreno GPUs (Mali, Xclipse, PowerVR) or GPU fallback strategies must include standalone `peanuts-conformance/2` evidence alongside `test_mali_hal_shadow.py` / `test_conformance_hal.py`.

## CI workflows and architecture guardrails

Pull requests are checked automatically across focused GitHub Actions workflows, enforcing core purity (no game-specific hacks inside shared runtime code) and maintainer-only protection over governance files via `.github/CODEOWNERS`:

| Workflow | Responsibility | Key checks |
|---|---|---|
| `.github/workflows/policy.yml` | Policy & Architecture Guards | `check_core_purity.py` (blocks mixing `games/` with `crates/`/`engine/`, blocks per-game core branches and baseline growth, checks LF line endings), `check_game_ids.py --new`, `check_copyright_headers.py`, `check_no_hotpath_env.py`, `check_no_new_c_subsystems.py`, `check_no_internal_reflection.py`, `check-publish.sh` |
| `.github/workflows/rust-core.yml` | Core Engine & Rust Workspace | `cargo test --workspace --locked`, `cargo clippy --all-targets -D warnings`, PR `rustfmt` diff check, `rust_core_gate.py`, native C host test (`t_android_texlimit.c`), Android NDK clang syntax checks |
| `.github/workflows/conformance-apk.yml` | Android Conformance APK | Builds standalone `dev.peanuts.android.conformance`, verifies via `check-apk-holes.py` and `aapt2` |
| `.github/workflows/peanuts.yml` | Peanuts Tests & PR Checks | `tests/test_*.py`, `engine/peanuts/import` CTest, profile checks, blocking `check_game_ids.py --new`, `scripts/pr_checks.sh` |
| `.github/workflows/game-lane.yml` | Games & Kits Lane | `pr_ready.py`, per-game `check-profiles.sh`, `kits.py equivalence`, automated `game-lane` labeling and author review requests |
| `.github/workflows/docs.yml` | Docs & Switch Reference | `packer/tests/test_docs.py` and `scripts/docs_style.py` |
| `.github/workflows/protected-files.yml` | Governance & Protected Paths | Rejects PRs modifying `.github/CODEOWNERS`, `.github/workflows/`, `LICENSE`, `VERSION`, `kits/signing-key.pub`, baselines, or guard scripts unless opened by `@davdxpx` or `@igawa6` |

## How changes get in

Every PR goes through maintainer review ([07-pr-review.md](peanuts-docs/agents/07-pr-review.md)), CI verification across the workflows above, and device validation before merging into `dev`. Merged changes ship in the next preview or release build.
