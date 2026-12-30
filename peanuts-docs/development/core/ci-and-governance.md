# CI Architecture Guardrails, Strangler-Fig Migration, and Governance

Architectural rules written only in documentation decay rapidly under daily contributor volume. Peanuts Native therefore treats CI as the repository's architecture immune system: every subsystem boundary, layer separation rule, configuration invariant, copyright notice, and file-hygiene constraint is enforced mechanically on every pull request and push through focused GitHub Actions workflows and Python ratchets.

```text
  Pull Request / Local Commit
         |
         +--> [Local Gate] python3 scripts/rust_core_gate.py
         |      cargo test --locked | cargo clippy -D warnings | 7 guard scripts |
         |      23 unittest modules | LF-only check | check-publish.sh
         |
         +--> [GitHub API Guards (no PR checkout)]
         |      protected-files.yml (.github/CODEOWNERS from base branch)
         |      game-lane.yml       (single-game detection + kit-notes review ping)
         |
         +--> [Code & Policy Workflows]
                policy.yml          (purity, game IDs, copyright, hot-path env,
                                     no new C subsystems, no internal reflection)
                rust-core.yml       (Rust workspace, cbindgen NDK clang C11/C++17)
                conformance-apk.yml (standalone conformance APK + check-apk-holes)
                docs.yml            (Markdown links/anchors + docs_style.py)
                peanuts.yml         (tests/, importer ctest, profiles, pr_checks.sh)
```

## Strangler-Fig migration discipline

Peanuts Native transitions from monolithic C and Python subsystems into the Rust `crates/` workspace without stalling `dev` or breaking active titles. Migration follows four strict Strangler-Fig rules:

1. **Carve typed C99 seams before porting:** New Rust runtime crates (`rt-config`, `rt-gpu-hal`, `rt-framegen`, `rt-companion`) publish deterministic headers via `cbindgen` into `engine/include/` (`pn_engine_config.h`, `pn_gpu_hal.h`, `pn_framegen.h`, `pn_core_host_api.h`). These four generated headers are never hand-edited; the fifth header there, `pn_rt_env.h`, is hand-written C and has a normal line ceiling.
2. **Panic-safe, single-owner FFI:** Every `extern "C"` entry point that can panic wraps execution in `std::panic::catch_unwind` (one that cannot, such as a single comparison rule, does without) and converts failures into explicit C error enums or safe fallback values. Ownership never crosses language boundaries ambiguously: resources created in Rust are freed exclusively by Rust.
3. **Prove parity before retiring legacy code:** Build-engine replacements must pass `crates/golden` SHA-256 byte-for-byte parity against the Python reference pipeline ([build-engine.md](build-engine.md)). Runtime replacements must pass `vka_conformance` synthetic scenarios ([conformance.md](conformance.md)) plus real-device FPS, thermal, and RAM verification.
4. **Delete superseded C files rather than maintaining two paths:** Once a subsystem replacement is verified, the retired legacy C file is removed from `scripts/c_subsystem_baseline.json`, shrinking the C baseline monotonically (`scripts/check_no_new_c_subsystems.py`). Every remaining C/C++ file has a line ceiling there, and GPU driver checks outside the HAL have per-file ceilings in `scripts/driver_branch_baseline.json` (`scripts/check_driver_branches.py`, empty today); both only go down.

### Migration tracks and exit bars

| Migration Stage | Target Crates / Boundaries | Mandatory Exit Bar |
|---|---|---|
| **Build Engine & `.pnk` Foundation** | `archives`, `shader-split`, `spv-passes`, `rewriter`, `golden`, `peanuts-pack`, `android-pack-jni`, `davdxpx/pnk-crates` | 100% SHA-256 parity in `crates/golden`; zero Scudo OOMs on large UE/Unity titles; on-device `profile.bin` compile |
| **Control Plane & Epochs** | `rt-config`, `vka_rt_config.c`, `rt-vk-backend diag/host/live.rs` | Zero `getenv()` / `VKA_ENV` in `engine/gfx/**`, `engine/host/**` (deny-by-default, allowlist <= 20 entries), `MIGRATED_C_FILES` and `crates/rt-*`; 271/271 `game.tsv` -> `runtime.toml` -> `PnEngineConfig` tests passing |
| **Multi-GPU HAL & Frame Generation** | `rt-gpu-hal`, `rt-framegen`, `vka_hal.c`, `vka_shadow.c`, `vka_bcn_fallback.c`, `lsfg/*` | 9/9 PASS on `nxconformance` Standard and Simulated Mali modes; `fg.chain_smoke <= 4.0 MiB` RSS delta; `PN_GPU_FLOOR_BEAT=0` verified |
| **Host, Companion & App Shell** | `rt-companion`, `CompanionDisplayController`, `PnkImporter`, `PnkStore`, `KitFile` | Zero internal `Class.forName` reflection; `pn_companion_is_active() == 0` zero-idle verified; static Java dispatch |

To track profile coupling across the 271-title corpus, `scripts/game_levels.py` prints each title's depth (`L0` data-only including `patches.tsv`, `L1` repair `goal: host` key or repair option in `docs_patches.py`, `L2` profile Python code in `patches.py`, `L3` game named in shared code), driving `L3` to zero and shrinking `L1` as root-cause fixes land.

## Complete CI workflow matrix and internals

Eleven workflows under `.github/workflows/` partition verification across fast guards, Rust/NDK compilation, Android APK packaging, tool tests, documentation checks, and nightly fuzzing. Each check of `scripts/rust_core_gate.py` has one home in CI (`tests/test_ci_layout.py`): the guards in Guards, the Rust steps in Rust, every other `tests/test_*.py` in Tools:

| Workflow | Triggers | Scope & Internal Mechanics |
|---|---|---|
| `policy.yml` (Guards) | PR (`opened`, `reopened`, `synchronize`, `edited`, `labeled`, `unlabeled`), push to `main`, `dev`, integration branches & dispatch | Job **Architecture guards**: `scripts/rust_core_gate.py --ci guards`, every guard as its own log section and all of them even after a failure. A pull request passes its base, author and labels (`--base`, `--pr-author`, `--labels`, `--check-publish`); a push passes the commit it replaced as `--base`; a dispatch with `-f base=<ref>` compares with the branch point from that ref |
| `rust-core.yml` (Rust) | PR & push to `main`, `dev`, integration branches | Job **Workspace, clippy and FFI tests**: `scripts/rust_core_gate.py --ci rust` (rustfmt, `cargo test`, clippy, the vendor check, the Rust core unit tests); job **Rust against the C it replaced**: `--ci parity`, the three long comparisons; cache: `Swatinem/rust-cache` (registry, git dependencies, dependency builds; saved from pushes only). Job **C headers under NDK clang**: the cbindgen-generated `engine/include/pn_*.h` as C11 and C++17 under `aarch64-linux-android31-clang`, and `rt-vk-backend diag/host/readiness.rs`, `rt-vk-backend diag/host/conformance.rs`, `vka_hal.c`, `vka_rt_config.c`, `vka_shadow.c`, `vka_bcn_fallback.c` under `aarch64-linux-android33-clang`; fails when the runner has no NDK. Job **C host tests (arm64)**: `make -C engine/host/tests run` and `make -C engine/gfx/tests run` on an arm64 Linux runner, where also the tests with the host's arm64 inline assembly build (`ARM64_T` in the Makefile) |
| `conformance-apk.yml` (Android) | Path-filtered PR & push (`rt-vk-backend diag/host/conformance.rs`, `vka_hal.*`, `vka_shadow.c`, `vka_bcn_fallback.c`, `vka_framegen.c`, `vka_*.c`, `lsfg/**`, `app/src/conformance/**`, `ConformanceActivity.java`, `crates/**`, `engine/include/**`, `app/host/**`, `app/build.gradle`) | Job **Conformance APK** builds `app/out/nxnative-android-conformance.apk` with `aarch64-linux-android` + `cbindgen` (`-PnxApp=conformance -PnxGenericHost=true -PnxPackEngine=fake -PnxLabel="Peanuts Conformance"`), verifies package integrity via `scripts/check-apk-holes.py` and `aapt2 dump badging`, and uploads `nxnative-android-conformance` |
| `peanuts.yml` (Tools) | PR, push (`main`, integration branch) & dispatch | Job **Tool tests, importer and profiles**: `scripts/run_tool_tests.py -j 4` runs every `tests/test_*.py` that is not a guard or Rust core test of `rust_core_gate.py`, each as its own process; a failing module needs its row in `tests/known_failures.tsv` (owning area, kind: `windows-path`, `os-fork`, `missing-tool` or `real`, why), and the list only shrinks: a listed module that passes fails the run until its row goes. Then `ctest` on `engine/peanuts/import` (including `ncz_test`), `check-profiles.sh`, `check-runtime-profile.sh`, `check-runtime-version.sh` and `game_levels.py`, also after a failure. Job **What this pull request makes fail** runs `scripts/pr_checks.sh` on every pull request not to `main`, and on a branch started by hand (input `base`: the integration branch; for a branch already in it, name an older ref, such as the last release's tag), comparing its head with the merge-base; it repeats a few Guards and Tools checks (switch tables, profiles, publish hygiene) to tell which failures the pull request adds |
| `game-lane.yml` | PR touching `games/**`, `kits/games/**`, `kits/mods/**`; `pull_request_target` on PR events | Job `rules` (`pull_request`, read-only token) runs `scripts/pr_ready.py --base`, per-game `check-profiles.sh`, `scripts/kits.py equivalence --only`, and `packer/tests/test_docs.py`. Job `lane` (`pull_request_target`, zero checkout of PR code) inspects up to 300 changed files via GitHub API, applies the `game-lane` label when only one game's files changed, and mentions authors from `kits/games/<id>.tsv` |
| `docs.yml` (Docs) | PR & push to `main`, `dev`, integration branches | Job **Links, anchors and style**: `python3 packer/tests/test_docs.py` (every relative link, GitHub heading anchor, symlink resolution, and doc index) and `python3 scripts/docs_style.py <base> HEAD` on PRs |
| `protected-files.yml` | `pull_request_target` & `pull_request` | Reads `.github/CODEOWNERS` exclusively from the base branch via GitHub API (`contents/.github/CODEOWNERS`), checks changed and renamed filenames (up to 3,000 files), fails if an unlisted login touches a protected path, and closes unauthorized PRs on `pull_request_target` |
| `catalog.yml` | Push to `main` on catalog inputs; daily cron (`23 3 * * *`); manual dispatch | On `igawa6/peanuts-native`, runs `scripts/games_catalog.py --refresh` and `scripts/issue_forms.py`, committing updates to `release/games.json`, `app/src/main/res/raw/peanuts_games.json`, `release/games.tsv`, `peanuts-docs/players/supported-games.md`, and `.github/ISSUE_TEMPLATE` |
| `fuzz.yml` | Nightly cron (`17 3 * * *`); manual dispatch | Runs `atheris` (libFuzzer) harnesses (`packer/fuzz/fuzz_*.py`) over synthetic in-code seeds against `packer/fuzz/known.tsv`; discoveries enter `packer/fuzz/corpus` and replay on every PR via `packer/tests/test_fuzz_corpus.py` |
| `lint-python.yml` | Path-filtered PR & push (`**.py`, `pyproject.toml`, `lint.txt`, `lint_python_baseline.tsv`) | Guarded by `vars.UPSTREAM_CI == 'true'`; runs `ruff` and `pyright` against `tools/lint_python_baseline.tsv` so findings never grow above base |
| `release-preview.yml` | Manual `workflow_dispatch` (`tag`, `version`, `version_code`, `upload_to_release`) | Refuses a tag, version or version code that would not install over the last core release (`scripts/check_core_release.py`, against the remote's tags), then builds tagged Conformance Preview APKs (`peanuts-native-conformance-<tag>.apk`), verifies with `check-apk-holes.py` and `aapt2`, writes `SHA256SUMS.txt`, uploads bundle artifacts, and (`davdxpx` or `igawa6` only) uploads the APK and `SHA256SUMS.txt` to the release of that tag, which David made with its notes; it never makes a release (`tests/test_check_core_release.py` refuses a workflow that does) |

### Security isolation for `pull_request_target` workflows

Two workflows (`protected-files.yml` and `game-lane.yml`'s `lane` job) run on `pull_request_target` so they can label or close pull requests without exposing repository secrets to untrusted fork code:

- `protected-files.yml` never checks out the PR branch at all; it queries `.github/CODEOWNERS` from `ref="$BASE"` and compares changed/previous paths returned by `repos/$REPO/pulls/$PR/files`.
- `game-lane.yml` `lane` checks out only `scripts/game_lane.py` from the default branch via sparse checkout, fetches changed file lists from the GitHub API, and reads `kits/games/<game>.tsv` from `$BASE`.

### Android SDK, NDK, and toolchain pinning

`conformance-apk.yml` and `release-preview.yml` pin exact Android build components (`platforms;android-36`, `build-tools;36.0.0`, `cmake;3.22.1`, `ndk;28.2.13676358`, JDK 17, Rust `aarch64-linux-android` target, and `cbindgen`), while `policy.yml` and `rust-core.yml` run with `PYTHONUTF8="1"` on Python `3.12` (`ubuntu-24.04`) and `peanuts.yml` / `game-lane.yml` run on Python `3.14` with `.github/requirements/lint.txt`. Every GitHub Action across `.github/workflows/` is pinned to an immutable commit SHA.

### Fuzzing, catalog synchronization, and preview releases

Three supporting workflows maintain parser hardening, catalog consistency, and signed preview distribution without slowing down normal pull requests:

- **Nightly parser fuzzing (`fuzz.yml`):** Executes `packer/fuzz/fuzz_*.py` harnesses under `atheris` (libFuzzer) for a configurable duration (`60 s` default) using synthetic in-code seeds only (never game dumps). Known issues recorded in `packer/fuzz/known.tsv` are skipped; new crashes, hangs, or oversized allocations fail the nightly run and upload `fuzz-findings` artifacts for 30 days. Confirmed inputs are added to `packer/fuzz/corpus` and replayed on every PR via `packer/tests/test_fuzz_corpus.py`.
- **Catalog and issue-form sync (`catalog.yml`):** Runs on `igawa6/peanuts-native` when `release/release-titles.txt`, `VERSION`, `release/games.tsv`, `games/*/game.tsv`, `games/*/README.md`, `scripts/games_catalog.py`, or `scripts/issue_forms.py` change on `main` (and daily at `23 3 * * *` UTC to pick up new companion releases). Regenerates `release/games.json`, `app/src/main/res/raw/peanuts_games.json`, `release/games.tsv`, `peanuts-docs/players/supported-games.md`, and `.github/ISSUE_TEMPLATE`, keeping `About > Games` and issue forms synchronized without manual edits.
- **Preview release builds (`release-preview.yml`):** Triggered manually via `workflow_dispatch` with explicit `tag`, `version`, `version_code`, and `upload_to_release`. Checks them with `scripts/check_core_release.py` (core-0.1.<n>, 0.3.0.<n>-core.1.<n>, 300000 + n, above the newest core tag), then compiles `peanuts-native-conformance-<tag>.apk`, validates package structure via `check-apk-holes.py` and `aapt2`, generates `SHA256SUMS.txt`, uploads `preview-release-<tag>`, and, for `davdxpx` or `igawa6` only, uploads the files to the release David made for the tag (`check_core_release.py --upload`: the tag exists and is the newest); a workflow never makes a release.

### Step-by-step execution of `policy.yml` and `rust-core.yml`

Both run `scripts/rust_core_gate.py` with `--ci`, which runs one group of its steps, each as a foldable log section, and every step of the group even after one fails (`::error` names each failed step). Locally the gate runs all steps and stops at the first failure.

`policy.yml` (Guards, `--ci guards`, `timeout-minutes: 10`, `contents: read`), in order:

1. `check_copyright_headers.py` (with `--base` and `--pr-author` on PRs; full tree on push).
2. `check_game_ids.py --new`.
3. `check_core_purity.py` (`--base --pr-author --labels --summary-file "$GITHUB_STEP_SUMMARY"` on PRs; `--check-tree` on push).
4. `check_no_hotpath_env.py`.
5. `check_no_new_c_subsystems.py` (with `--base`), then `check_c_density.py --base` (a changed C line holds no more statements or blocks than the line it was, and does not grow by more than 60 characters of code unless only names or numbers changed: the line ratchet is never met by packing code into existing lines; new logic goes to Rust). The packed lines that reached the integration branch before the check are listed in `scripts/c_density_baseline.json` (path, the line's code hash, its commit); each stays as it is until its owner splits the decision out, and then its row goes: the list only shrinks.
6. `check_driver_branches.py`.
7. `check_shader_keys.py` (no 64-bit shader keys compared in engine code; per-file ceilings in `scripts/shader_key_baseline.json`, lower only).
8. `check_crate_layers.py` (crate layers: base, runtime, build, tool; a runtime crate depends on base crates only; every generated `engine/include/pn_*.h` has a cbindgen parity test in its crate).
9. `check_no_working_name.py` (the runtime has no version in its name; only a workflow's `branches:` list may name the git branch).
10. `check_no_internal_reflection.py`.
11. `check_knowledge_ledger.py` (open knowledge-ledger rows stay with their C code; with `--base`), then `check_function_ledger.py --base` (a function no C source takes over and a branch on a GPU driver or a switch that a change removes from the C have a row: moved to a named Rust function with its test, or gone as dead or replaced; rows do not go, filled rows stay filled; `peanuts-docs/development/core/functions/README.md`).
12. The switch tables: `packer/env_switches.py --check`, `packer/advanced_switches.py --check`.
13. `python3 -m py_compile` of `scripts/check_*.py`, `scripts/rust_core_gate.py`, `scripts/run_tool_tests.py`.
14. The guard scripts' own tests (`GUARD_TEST_MODULES`: `test_check_no_hotpath_env`, `test_no_new_c_subsystems`, `test_check_c_density`, `test_check_driver_branches`, `test_no_working_name`, `test_check_core_release`, `test_check_shader_keys`, `test_check_crate_layers`, `test_no_internal_reflection`, `test_knowledge_ledger`, `test_function_ledger`, `test_copyright_headers`, `test_core_purity`, `test_protected_files`, `test_ci_layout`, `test_run_tool_tests`).
15. `sh scripts/check-publish.sh <base>` (on pull requests).
16. `check_lf_only()`: zero CR bytes across `LF_CHECK_ROOTS`.

`rust-core.yml` (Rust, `--ci rust`, `timeout-minutes: 25`):

1. rustfmt: every workspace crate but those in `FMT_PENDING` (crates not yet in rustfmt's form; the list only shrinks: a pending crate that is formatted fails until it leaves the list) passes `cargo fmt --check`. Crate by crate, not file by file: rustfmt follows a file's `mod` declarations, so a changed `lib.rs` would check the whole crate, and a generated module (`rt-ir/src/gen.rs`) is skipped on its `mod` line.
2. `cargo test --workspace --locked`.
3. `cargo clippy --workspace --all-targets -- -D warnings`.
4. `check_rust_vendor.py` (`cargo vendor` of `crates/` into a temporary folder: no binary file outside `tests/`/`benches/` and no crate without a licence beyond the script's known lists, under its size ceiling).
5. `python3 -m unittest -v` across `UNITTEST_MODULES`, the tests that build with cargo, a JDK or the C toolchain (`test_check_rust_vendor`, `test_conformance_hal`, `test_pnk_importer`, `test_rust_pack_bridge`, `test_packservice_rust_cutover`, `test_core_rt_fixes`, `test_mali_hal_shadow`, `test_hal_rt_migration`, `test_rust_libs_mandatory`, `test_framegen_ui`, `test_conformance_apk`, `test_ctl`, `test_wp20_companion_and_rewrite`, `test_battle3_env_boundary`, `test_pnk_phase3`, `test_track_e_split`, `test_android_readiness`, `test_android_recommend`, among others).

Its second job checks the generated C headers under the NDK's clang (see the table above).

## Exact guardrail script specifications

Every architectural invariant maps to a deterministic Python check under `scripts/` backed by unit tests in `tests/`.

### `scripts/check_core_purity.py`

Checks PR diffs (`--base ... --head ...`) and full repository trees (`--check-tree`) across five rules:

1. **Layer classification (`classify_layer`):** Every modified path maps to one of seven layers:

| Layer | Matched Repository Paths |
|---|---|
| `core` | `crates/`, `engine/` |
| `packer` | `packer/` |
| `app` | `app/` |
| `games` | `games/`, `kits/games/`, `kits/mods/` |
| `docs` | `peanuts-docs/`, `*.md` |
| `ci` | `.github/`, `scripts/check_*.py`, `scripts/rust_core_gate.py` |
| `other` | Any path outside the six layers above |

2. **Layer boundary rule:** Mixing `games` profile edits with `core` (`crates/` or `engine/`) edits in the same pull request fails unless the PR author is in `MAINTAINERS` (`davdxpx`, `igawa6`) or a maintainer explicitly applies the `core-and-profile` label.
3. **Per-game branch heuristic (`scan_added_core_lines`):** Scans added lines in `(crates|engine)/.*\.(rs|c|h|cc|cpp|hpp)$` (excluding `tests?/`, `examples?/`, `third_party/`, `fuzz/`, `test_*`, `*_test.rs`, `crates/golden/`, and `engine/mods/`) after stripping `//` and `/* */` comments (`strip_c_rust_comment`). Fails if code introduces:
   - Any 16-hex Switch title ID (`(?<![0-9A-Fa-f])0[14]00[0-9A-Fa-f]{12}(?![0-9A-Fa-f])`) except firmware/system titles (`01000000000[0-9a-f]{5}`).
   - Explicit comparisons against `title_id` or `game_id` (`strcmp`, `strncmp`, `==`, `!=` against string or `0x0100...`/`0x0400...` literals).
   - `DM_GAME_*` per-game macro tokens (`\bDM_GAME_[A-Za-z0-9_]+`) in added diff lines.
4. **Anti-ratchet baseline guard:** Compares entry counts before and after the PR for three protected baseline files:
   - `release/game-ids-allowlist.tsv` (active non-comment line count)
   - `scripts/c_subsystem_baseline.json` (number of `"files"` entries; the line ceilings themselves are guarded by `check_no_new_c_subsystems.py --base`)
   - `tools/lint_python_baseline.tsv` (sum of finding counts)
   Baseline counts may only shrink or stay equal unless a maintainer in `MAINTAINERS` applies the `baseline-update` label.
5. **LF hygiene and PR scope summary:** Rejects `\r` bytes in added/modified non-Windows files (allowing `.bat`, `.ps1`, `.cmd`, and binary formats listed in `BINARY_EXTS`) and across `crates`, `scripts`, `.github`, and `peanuts-docs` (`LF_TREE_ROOTS`) in `--check-tree`. Emits a layer/LOC Markdown table to `--summary-file` (`GITHUB_STEP_SUMMARY`) and warns when a PR spans more than 3 layers or adds more than 1,500 lines.

Local invocations:

```sh
python3 scripts/check_core_purity.py --check-tree
python3 scripts/check_core_purity.py --base origin/dev --head HEAD
```

### `scripts/check_game_ids.py --new`

Enforces [ARCHITECTURE.md](../../project/ARCHITECTURE.md#rules) Rule P5 across shared decision code:

- **Target scope (`SHARED` minus `NOT_SHARED`):** Scans `crates/`, `engine/{host,gfx,peanuts,include,sanitizers}/`, `packer/`, `tools/`, `scripts/`, and `app/src/main/` across `.c`, `.h`, `.cc`, `.cpp`, `.hpp`, `.rs`, `.py`, `.java`, `.kt`, `.sh`, `.gradle`, `.cmake`, and `CMakeLists.txt` (excluding tests, `fuzz/`, `third_party/`, `rewriter_equiv/`, `examples/`, `crates/golden/`, `games/`, `packer/docs_patches.py`, and `scripts/repo_move.py`).
- **Detection:** Extracts all `main=<32-hex build ID>` tokens from `games/*/game.tsv`, strips comments (`Stripper` handling both `#`/`"""` Python and `//`/`/* */` C/Rust/Java syntax), and flags any non-system 16-hex title ID (`0100...` / `0400...`) or 16-to-32-hex build ID prefix not already recorded in `release/game-ids-allowlist.tsv`.
- **CLI modes:** `--new` (fail on non-allowlisted IDs), `--paths A B` (targeted files), `--warn` (emit GitHub `::warning` / `::notice` annotations without failing), and `--write-allowlist` (maintainer-only allowlist refresh when retiring entries).

### `scripts/check_copyright_headers.py`

Enforces maintainer-only copyright attribution across repository sources and PR diffs:

- **Allowed holders (`ALLOWED_AUTHORS`):** Only `davdxpx` and `igawa6` may hold or add `Copyright` or `SPDX-FileCopyrightText` lines in repository source files (`.c`, `.h`, `.cc`, `.cpp`, `.hpp`, `.rs`, `.java`, `.kt`, `.py`, `.sh`, `.gradle`) under `crates`, `app/src/main/java`, `app/src/ondevice/java`, `app/src/jvmtest`, `scripts`, `tests`, `packer`, and `engine/{include,peanuts,host,gfx}`.
- **Format & PR enforcement:** Rejects non-maintainer PR authors who add or modify copyright lines (even in `LICENSE`/`NOTICE`), except the exact line `// Copyright (C) <year> davdxpx` in a `.rs` file under `crates/`, which every Rust file there starts with, rejects combined three-way contributor strings in per-file headers (`COMBINED_THREE_WAY_RE`, keeping combined attribution in `LICENSE` / `NOTICE` only), and checks the first 25 lines of every scanned tree file.
- **Third-party exemptions (`SKIP_EXACT` and `SKIP_PREFIXES`):** Vendored and inherited components (`third_party/`, `packer/spirv_cross_bin/`, `app/src/main/assets/licenses/`, `engine/gfx/vk_android/{gsr2,sgsr,lsfg}/`, `engine/peanuts/rt/{mods,shim}/`, `vka_memu*`, `nvn.h`, `rt-texture`'s `layout.rs`, `vka_exec.c`, `vka_fileback.h`, `present/shaders/sgsr.rs`, `host_os/fps_lock/memory.rs`) retain their upstream notices untouched in tree scans, while non-maintainer PRs still cannot inject new `Copyright` lines outside `third_party/` and `packer/spirv_cross_bin/`.
- **Standard file headers for new or refactored core modules:**

```c
// Peanuts Native - <Short Subsystem Title>
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
```

Refactored or ported upstream subsystems include the upstream credit line:

```c
// Peanuts Native - <Short Subsystem Title>
// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// Based on upstream Peanuts Native <subsystem> by igawa6.
```

### `scripts/check_no_hotpath_env.py`

Enforces the single-configuration-boundary rule ([runtime-config.md](runtime-config.md)):

- **Scope (deny-by-default):** Scans every `.rs` file in `crates/rt-*` (exempting `crates/rt-config/` exclusively), every C/C++ source and header under `engine/gfx/` and `engine/host/` (`DENY_ROOTS`, no list to maintain), and the `engine/peanuts/` and `engine/mods/` files named in `MIGRATED_C_FILES`. `vka.h` and `rt-vk-backend diag/host/live.rs` implement the `VKA_ENV` boundary and may use that kind only.
- **Allowlist:** `scripts/hotpath_env_allowlist.tsv` (`<path or glob>` TAB `<reason>`, `#` comments, at most 20 entries) holds the exceptions: unit tests, the conformance runner, the driver loader, and the replay tool. An entry that matches no checked file or no remaining env read fails the check, so the list only shrinks; a run reports `allowlist <n>/20 entries`.
- **Forbidden patterns (`FORBIDDEN_PATTERNS`):** Strips comments and string literals (`CodeStripper`) and fails on any match of:
  - `getenv()` or `secure_getenv()` (`\b(?:secure_)?getenv\s*\(`)
  - `std::env::var` (`\b(?:std::)?env::(?:var|var_os|vars|vars_os)\b`)
  - `VKA_ENV` (`\b(?:VKA_ENV(?:F|_OPT|_STR)?|vka_env_(?:slow|opt_slow|str))\s*\(`)
- **CLI flags:** `--paths <files>` (targeted PR check; the allowlist applies, stale entries are not checked), `--manifest <file>`, and `--list-migrated` (every C/C++ file the rule checks, allowlisted files left out).

### `scripts/check_no_new_c_subsystems.py`

Enforces the Strangler-Fig migration direction:

- Scans C/C++ sources, headers, and fragments (`.c`, `.cc`, `.cxx`, `.cpp`, `.h`, `.hh`, `.hpp`, `.hxx`, `.inc`) under `DEFAULT_ROOTS` (`engine/`, `app/host/`) and compares the sorted list against `scripts/c_subsystem_baseline.json`. Only `engine/include/pn_*.h` headers whose first 10 lines carry the cbindgen marker (`Generated by cbindgen from crates/...`) are exempt (no entry, no ceiling): they grow with the Rust crates behind them. The hand-written `pn_rt_env.h` has a normal ceiling, and a new hand-written `pn_*.h` fails like a new `.c`. Any other new file, a header or `.inc` included from an existing `.c` too, fails like a new `.c` until a maintainer adds it to the baseline, ideally with an exception reason.
- Any unapproved new C/C++ file fails CI; new runtime or packer subsystems must live in Rust under `crates/` and expose `cbindgen` C99 headers in `engine/include/pn_*.h`.
- **C line ratchet:** `"files"` maps each file to its line ceiling (`"path": 1234`, the line count when recorded). A file above its ceiling fails. A file more than 25 lines below its ceiling, or deleted, only warns (exit 0, "run --update to lower the ceiling"), so contributors who cannot edit the protected baseline are never blocked; `--strict` turns that warning into a failure. Maintainers run `python3 scripts/check_no_new_c_subsystems.py --update`, which lowers ceilings and drops deleted files, and never raises a ceiling or adds a file.
- **Recorded exceptions:** A ceiling may only go up as `"path": {"ceiling": 1300, "exception": "<reason>"}` with a non-empty reason. With `--base <ref>` (pull requests in `policy.yml`, and `rust_core_gate.py --check-publish <ref>`), any ceiling above the one at `<ref>`, or any new entry, without a reason fails. A `<ref>` that does not resolve to a commit fails; a baseline file absent at `<ref>`, or one still in the old list form (`.c` files only, no ceilings), skips the raise check with a note.
- **Platform guards:** An entry with `"platform_lines": M` (as `{"ceiling": N, "platform_lines": M, "platform_exception": "<reason>"}`) counts its file without the branches Android does not take in its pure platform conditionals. A conditional is pure when each of its conditions names only platform macros (`__aarch64__`, `__x86_64__`, `__linux__`, `__ANDROID__`, `__APPLE__`, with `defined`, `!`, `&&`, `||`), every conditional around it is pure too, and the branches Android skips hold only pure conditionals. Each condition is evaluated with `__aarch64__`, `__linux__` and `__ANDROID__` defined and the other platform macros undefined: the branch taken there counts in full (its `#if` line too), and the other branches with their `#elif`/`#else` lines and the `#endif` are the file's platform lines. A feature flag, a number, `__ANDROID_API__ >= n` or an unknown macro counts the whole conditional and every one inside it. The platform lines are a ratchet of their own: more than `M` fails, fewer warns until `--update` lowers `M`, and with `--base` an `M` above the one at `<ref>`, or a new `platform_lines`, needs a non-empty `"platform_exception"`. That a platform branch holds no logic stays for review; the check bounds how many lines such branches hold. The x86_64 desktop replay (`crates/desktop-host`, testlab level 2) is the reason for the four entries today (`vka_draw.c`, `vka_enc.c`, `vka_guest.c`, `plat.h`).

### `scripts/check_driver_branches.py`

Keeps driver decisions in device probing and the HAL (`engine/gfx/vk_android/vka_dev.c`, `vka_hal.c`, `vka_hal.h`, `engine/include/pn_gpu_hal.h`, `crates/rt-gpu-hal`); everything else reads a HAL field (`vka_hal_defaults()`, `vka_hal_quirks()`):

- Scans `.c`, `.h`, `.cc`, `.cpp` and `.inc` files under `engine/` and `app/host/`, comments excluded, for a `VK_DRIVER_ID_*` constant, the `qcom_old` flag, a `driver_id` / `driverID` / `vendorID` comparison, a PCI vendor ID literal, or a device-name match.
- `scripts/driver_branch_baseline.json` lists per-file ceilings of such lines (empty today: no driver branch is left outside the HAL). A file may go below its ceiling, never above it, and a file that is not listed may hold none. `--update-baseline` only lowers ceilings.
- Out of scope: Java driver checks (`Readiness.java`, `Recommend.java`, `MaliDriver.java`) and Rust crates other than `crates/rt-gpu-hal`.

### `scripts/check_no_internal_reflection.py`

Enforces compile-time Java dispatch ([companion-and-extensions.md](companion-and-extensions.md)):

- Scans all `.java` files under `app/src/main/java` and `app/src/ondevice/java`, stripping `//` and `/* */` comments (`strip_comments_keep_lines`), folding string literal concatenations (`_fold_string_concats`), and resolving local `String` constants (`_extract_string_constants`).
- Permits explicit Android/Java framework reflection (`android.*`, `androidx.*`, `dalvik.*`, `java.*`, `javax.*`), and fails on any `Class.forName(...)` targeting `dev.peanuts.*` or `dev.nxnative.*` (or unresolved reflection inside files referencing internal prefixes).

Local check:

```sh
python3 scripts/check_no_new_c_subsystems.py
python3 scripts/check_driver_branches.py
python3 scripts/check_no_internal_reflection.py
```

### `scripts/rust_core_gate.py`

The unified local and CI verification command (`python3 scripts/rust_core_gate.py [--offline] [--ci rust|guards] [--base <REV>] [--pr-author <login> --labels <a,b>] [--check-publish <BASE_REF>]`). Without `--ci` it runs every step of both groups above (rustfmt, the guards, then cargo and the Rust core tests) and stops at the first failure. `--base` (or `--check-publish`'s base) is the commit the C ratchet, the density check and the knowledge ledger compare with; without it the density check takes `PN_BASE_REF`, else the branch's upstream, and with none of them compares nothing and says so. `--pr-author` turns the copyright and purity checks into their pull-request form.

## `.github/CODEOWNERS` governance and protected paths

[CODEOWNERS](../../../.github/CODEOWNERS) protects CI workflows, signing keys, licensing, release version files, ratchet baselines, and all guardrail scripts so a pull request cannot weaken its own checks. `.github/workflows/protected-files.yml` evaluates `.github/CODEOWNERS` directly from the base branch (validated by `tests/test_protected_files.py`: no wildcards, no team names, last matching path wins):

| Protected Path | Authorized Maintainers |
|---|---|
| `/.github/CODEOWNERS`, `/.github/workflows/` | `@igawa6 @davdxpx` |
| `/LICENSE`, `/VERSION`, `/kits/signing-key.pub` | `@igawa6 @davdxpx` |
| `/release/game-ids-allowlist.tsv`, `/scripts/c_subsystem_baseline.json`, `/scripts/driver_branch_baseline.json`, `/scripts/shader_key_baseline.json`, `/tools/lint_python_baseline.tsv` | `@igawa6 @davdxpx` |
| `/scripts/check_copyright_headers.py`, `/scripts/check_core_purity.py`, `/scripts/check_game_ids.py`, `/scripts/check_no_hotpath_env.py`, `/scripts/check_no_new_c_subsystems.py`, `/scripts/check_c_density.py`, `/scripts/check_shader_keys.py`, `/scripts/check_crate_layers.py`, `/scripts/check_rust_vendor.py`, `/scripts/check_no_working_name.py`, `/scripts/check_core_release.py`, `/scripts/check_driver_branches.py`, `/scripts/check_no_internal_reflection.py`, `/scripts/rust_core_gate.py` | `@igawa6 @davdxpx` |

Any pull request from an unlisted account that touches or renames a protected path fails immediately and is closed on `pull_request_target` with a list of the protected paths touched.

### Maintainer-only pull request labels and explicit overrides

Because GitHub restricts label assignment to repository maintainers with write permissions, several policy workflows rely on explicit labels as auditable architectural sign-offs:

| Label | Applied By | Effect on CI Guardrails |
|---|---|---|
| `core-and-profile` | Maintainers (`davdxpx` / `igawa6`) | Permits a single PR to touch both `games/` profiles and `crates/` or `engine/` core code in `check_core_purity.py` |
| `baseline-update` | Maintainers (`davdxpx` / `igawa6`) | Permits updating anti-ratchet baselines (`release/game-ids-allowlist.tsv`, `scripts/c_subsystem_baseline.json`, `tools/lint_python_baseline.tsv`) when paired with `CODEOWNERS` authorization |
| `migration` | Maintainers | Paired with an `"Identical output:"` body line, converts `pr_ready.py` split-rule and kit-notes checks into informational notes during maintainer-led profile migrations (`game-lane.yml`) |
| `game-lane` | `game-lane.yml` (`game_lane.py`) | Marks a PR that modifies strictly one game's files (`games/`, `kits/games/`, `kits/mods/`) and routes it to daily kit-fix batching |

## Commit hygiene, stacked PRs, and documentation rules

### Pull request workflow and `pr_ready.py` verification

Every contributor pull request follows `.github/pull_request_template.md` and `CONTRIBUTING.md`:

- **Branching and stacked PRs:** Normal feature and profile PRs target `dev` (rebased onto `dev`, never merging `dev` into the branch). Large cross-layer work splits into single-layer stacked PRs declaring `Depends on: #<n>` in the pull request body (`scripts/pr_ready.py`, `.github/pull_request_template.md`).
- **PR template requirements:** Contributors check the single primary layer (`Core runtime / GPU HAL / Rust crates`, `Android app / UI / build bridge`, `Packer tools / pipeline`, `Game profile`, or `Documentation / CI / scripts`), list exact hardware tested (device, SoC, GPU, driver), use `"should"` for unmeasured hardware behavior, and confirm all four Architecture Checklist boxes (zero game/build IDs in shared code, zero hot-path `getenv()`, new subsystems in `crates/`, maintainer-only copyright headers, LF endings, zero external tool attribution).
- **Versioned seams (P4 in [ARCHITECTURE.md](../../project/ARCHITECTURE.md#rules)):**
  - `pack.tsv` stays at `format 1`; new facts use optional rows.
  - Edits to Python rewriter files (`packer/patch_nso.py` and `REWRITER`) either attach a byte-identical `packer/rewriter_equiv/` copy verified by `packer/tests/test_rewriter_equiv.py` or explicitly declare `"Rewrite output: changes (<what>)"` in the PR body.
  - Observation gate numbers in `release/obs-gates.tsv` are strictly append-only (`tests/test_obs_gates.py`), never renumbered or reused.
  - Shader chain changes (`packer/dmsh_*.py`, `vk_android_*.py`) require regenerating `dmsh_chain.lock`, `dmsh_chain.h`, and `dmsh_chain_vk.h` via `tool_lock.py`, `dmsh_chain.py --header`, and `vk_android_build.py --header` by maintainers, plus a shader impact report (`scripts/vk_impact.py`, `pr_ready.py --impact`).

### Game-lane PR isolation (`game-lane.yml`)

Single-game profile PRs follow a dedicated fast lane:

1. Modify only `games/<title ID>/`, the game's row in `games/README.md`, and `kits/games/<title ID>.tsv` (no engine, launcher, or shared table edits; no binaries such as `vk_prewarm.bin`; no files over 10 MB).
2. Pass `python3 scripts/pr_ready.py`, `sh scripts/check-profiles.sh <title ID>`, `python3 scripts/kits.py equivalence --only <title ID>`, `python3 packer/docs_patches.py`, and `python3 engine/peanuts/profile/gen_runtime_profile.py check-all`.
3. Attach Tier A (named device, driver, full log, gameplay notes) or Tier B (10+ min Adreno Turnip gameplay with measured frame times, 10 s game-clock verification, peak RAM, and `.keys` files) evidence.

### Publish hygiene (`scripts/check-publish.sh`)

`scripts/check-publish.sh <since-ref>..HEAD` enforces two hard release gates before code reaches GitHub:

- **Rule 1 (Zero external tool attribution):** Inspects commit author/committer metadata and commit message bodies (`%an`, `%ae`, `%cn`, `%ce`, `%B`) and fails on any external tool/vendor identity or `Co-Authored-By`, `Signed-off-by`, `Generated with`, or `Assisted-by` attribution trailer.
- **Rule 2 (Zero private data):** Scans changed non-third-party files (`git diff --diff-filter=d`) for private LAN IP ranges, local workstation home or mount paths, `adb` wireless TCP ports, or personal email addresses.

### Documentation verification (`docs_style.py` and `test_docs.py`)

`docs.yml` runs two verification tools on every documentation pull request:

- **`scripts/docs_style.py <base> HEAD`:** Inspects added vs removed Markdown diff hunks under `peanuts-docs/` (skipping script-generated pages `symptoms.md`, `game-patches.md`, `CONTRIBUTORS.md`, `nxnative.md`) and fails if any Unicode em dash (`U+2014`), en dash (`U+2013`), or bullet character (`U+2022`) is added. Use ASCII hyphens `-`, colons `:`, commas, or `"to"` instead.
- **`packer/tests/test_docs.py`:** Validates that every relative Markdown file link and GitHub heading `#anchor` resolves across the entire repository (following symlinks from their own directory), verifies generated indexes (`symptoms.md`, `game-patches.md`, `nxnative.md`), and enforces `games/<id>/README.md` + `games/README.md` coverage.

## Quick troubleshooting for common CI failures

| CI Failure / Script | Root Cause | Exact Fix |
|---|---|---|
| `check_core_purity.py` layer boundary error | PR edits both `games/` and `crates/` or `engine/` | Split into stacked PRs (`Depends on: #<n>`) or request maintainer `core-and-profile` label |
| `check_game_ids.py --new` failure | Switch title ID or build ID added inside `crates/` or shared `engine/` | Move per-game tuning into `.pnk` `runtime.toml` / `patches.toml` or `games/<title ID>/` |
| `check_no_hotpath_env.py` failure | `getenv()` or `VKA_ENV*` added inside `crates/rt-*`, `engine/gfx/`, `engine/host/` or `MIGRATED_C_FILES`, or a stale allowlist entry | Add typed field to `PnEngineConfig` / `PnLiveControls` in `crates/rt-config` and regenerate `pn_engine_config.h` (or `pn_env_get` for a start-time read outside the hot path); remove allowlist entries whose file has no env read left |
| `check_no_new_c_subsystems.py` failure | New `.c`/`.cpp` file created under `engine/` or `app/host/`, or a C/C++ file grew past its line ceiling | Implement new subsystem under `crates/` and expose via `cbindgen` in `engine/include/`; a shrink only warns; maintainers lower the ceiling with `--update` |
| `check_c_density.py` failure | A changed C line got more `;`/`{`/`}` than the line it was (statements or a block appended to it), or grew much longer, so the change stayed under the line ratchet by packing | Put the decision in the Rust crate and let C call it in one line; a real new C line is counted by the ratchet and needs its ceiling raised with a reason. A call swapped for another passes on its own |
| `check_driver_branches.py` failure | New `VK_DRIVER_ID_*`, `qcom_old`, `driver_id`, or vendor ID check outside `vka_dev.c`, `vka_hal.c`, or `crates/rt-gpu-hal` | Read a HAL field (`vka_hal_defaults()`, `vka_hal_quirks()`) instead of checking the driver |
| `check_no_internal_reflection.py` failure | `Class.forName("dev.peanuts...")` or `"dev.nxnative..."` in Java | Replace with direct static Java method or callback interface |
| `check_copyright_headers.py` failure | Non-maintainer modified a copyright header or used combined text | Leave existing headers intact; in a new Rust file under `crates/` use exactly `// Copyright (C) 2026 davdxpx`; keep per-file headers strictly to maintainer format |
| `docs_style.py` / `test_docs.py` failure | Added em/en dash or bullet, CRLF, or broken relative link/anchor | Replace dashes with `-`, `:`, or `,`; normalize to LF; verify target heading slug |

## `GPL-3.0-only` and upstream MIT licensing boundaries

Peanuts Native maintains explicit license boundaries across its inherited base and newly designed Rust core:

| Component / Layer | License | Boundary Details |
|---|---|---|
| Upstream base (`nxnative` / `Swap2-Native`) | `MIT` | Preserved in [LICENSE](../../../LICENSE) and retained on unmodified MIT files |
| Rust Core Workspace (`crates/`) & `davdxpx/pnk-crates` | `GPL-3.0-only` | Declared in [crates/Cargo.toml](../../../crates/Cargo.toml) (`license = "GPL-3.0-only"`, `Copyright (C) 2026 davdxpx`), enforced per-file by `check_copyright_headers.py` |
| GPL runtime & translator modules (`lsfg`, `libdmsh_xlate.so`, `vka_memu.c`, `ooz`) | `GPL-3.0-or-later` | Detailed in [app/NOTICE.md](../../../app/NOTICE.md); linking these and `crates/` makes the distributed Android APK and `libnxhost.so` a GPL-3.0 work as a whole |
| Third-party attributions | Upstream notices | Isolated under `third_party/`, `NOTICE`, `THIRD_PARTY_NOTICES*`, and [app/NOTICE.md](../../../app/NOTICE.md) |

## Authorship and governance attribution

The Strangler-Fig Rust migration discipline, CI purity and anti-ratchet guardrails, `CODEOWNERS` governance model, and conformance release workflows were designed and built by [davdxpx](https://github.com/davdxpx) (**Co-Lead & Chief Architect**), integrating upstream profile lane checks, fuzzing, catalog generation, and repository guardrails established by [igawa6](https://github.com/igawa6).
