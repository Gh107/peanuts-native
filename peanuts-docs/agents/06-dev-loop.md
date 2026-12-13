# 06 — The developer loop: which tool when, and before a pull request

One page for people and agents: the tools this repository has for building, running, debugging, measuring and checking a change, when to use which, and what a pull request needs. It links to where each tool is described instead of repeating it. Game files, builds and runs stay outside the repository ([AGENTS.md](../../AGENTS.md)).

Banana Native's target is Android: a change is checked with the unit tests, the Python tests and short runs on a phone ([Checking a change for Android](#checking-a-change-for-android)). The Mac tools in sections 1-5 are nxnative's upstream toolchain, used for bring-up, shader builds and debugging; they are not a required check.

## Checking a change for Android

1. **Unit tests**: `make -C engine/host/tests GAME=<id> run` for the host; `make -C engine/gfx/tests GAME=<id> run` when the change reaches graphics or the unified shader chain (`DMSH_VK_CHAIN`).
2. **Python tests**: `python3 -m unittest discover -s packer/tests` (with `DM_GAME=<id>`). They include the launcher's plain-Java parts, checked on the JVM by the `test_android_*.py` and `test_launcher_settings.py` tests (front ends, shader libraries, saves, pack finding, driver zips, the readiness check), and the pack script (`test_pack_android.py`).
3. **A phone run** ([peanuts-docs/development/android/TESTING.md](../development/android/TESTING.md)): install and run only the test app `dev.nxnative.android.test.peanuts`, never the release app `dev.nxnative.android.peanuts` or a player install. Never delete or overwrite a save folder: test runs use a copied `DM_SAVE` ([Saves](../development/android/TESTING.md#saves)). About 20 s of roaming play after the level loads is enough ([Fast test runs](../development/android/TESTING.md#fast-test-runs)); read the log with `mistel-cli recomp diagnose <log> --json` or `packer/log_digest.py` for new `[RED]` lines, crashes and frame times. Every round includes one run on the system driver and one on a Turnip driver through `DM_VK_DRIVER` ([Custom GPU drivers](../../app/README.md#custom-gpu-drivers)). Force-stop the test app afterwards (`adb shell am force-stop dev.nxnative.android.test.peanuts`).
4. **The pull request** names the tests that ran, the games and versions played on the phone, the phone and both drivers, measurements before and after where the change is about speed, memory, power or heat, and what was not checked.

### Guided studio, CLI, and MCP tooling

When iterating on game dumps, profiles, content recipes, or portable `.pnk` build kits, `mistel-cli` (`--json`) and the local `mistel mcp` server wrap the full bring-up and kit loop using the same core validation paths ([NEW-GAME.md](../development/NEW-GAME.md#recommended-toolset-mistel-studio-cli-and-mcp), [pnk-kits.md](../development/pnk-kits.md)):

- **Environment and stage guidance**: `mistel-cli recomp doctor --json` (`recomp.doctor`), `mistel-cli recomp next [<project-dir>] [--work <work-dir>] --json` (`recomp.next`), `mistel-cli recomp engines --json` (`recomp.engines`), `mistel-cli recomp connect-engine` (`recomp.connect_engine`).
- **Ingest, survey, and project init**: `mistel-cli recomp probe <input>... --json` (`recomp.probe`), `mistel-cli recomp ingest <input>... -o <work-dir> --json` (`recomp.ingest`), `mistel-cli dump inspect <dir> --json` (`dump.inspect`), `mistel-cli recomp survey <work-or-exefs-dir> --json` (`recomp.survey`), `mistel-cli init <dump-dir> -o <project-dir> --json` (`project.init`).
- **Pack, patch check, and update porting**: `mistel-cli recomp pack <input>... [--code-only] --json` (`recomp.pack`), `mistel-cli check-patches <project-dir> [--dump <dir>] --json` (`profile.check_patches`), `mistel-cli recomp port-update --old <exefs-dir> --new <exefs-dir> --project <dir> --json` (`recomp.port_update`), `mistel-cli display plan <screen.toml> --aspect <ratio> --json` (`display.plan`), `mistel-cli content list` / `content preview` (`content.list`, `content.preview`).
- **Allowlisted device lab and triage**: `mistel-cli lab targets --json` (`lab.targets`), `mistel-cli lab push <artifact> --target <id> --json` (`lab.push_artifact`), `mistel-cli lab smoke --target <id> --title <title_id> --seconds 20 --json` (`lab.run_smoke`, isolated `DM_SAVE`, refuses `dev.nxnative.android.peanuts`), `mistel-cli lab pull-seeds --target <id> --title <title_id> --out <dir> --json` (`lab.pull_seeds`), `mistel-cli recomp diagnose <log> --json` (`recomp.diagnose`).
- **Portable `.pnk` kit export and verification**: `mistel-cli export peanuts <project-dir> -o <out.pnk> [--dry-run] --json` (`kit.export`, `project.export`), `mistel-cli verify-kit <file.pnk> [--dump <dir>] [--trust <file>] --json` (`kit.verify`, `artifact.verify`), `mistel-cli diff-kit <old.pnk> <new.pnk> --json` (`kit.diff`). Signing keys remain human-only in the OS keychain and are never exposed over MCP. Use `pnk-check` (`probe`, `install`, `compile-profile`, `diff-impact`) for standalone `.pnk` validation and `profile.bin` checks.

## 1. Build and run on the Mac (upstream toolchain)

| Step | Tool | Details |
|---|---|---|
| Pack a game for the Mac | `scripts/build_ipa_from_nsp.py <dump folder> --platform mac` | Extraction, rewriter, shader split and chain, the Mac host; prints the command that runs the game. [A Mac-only build](../development/development.md#a-mac-only-build-for-development) |
| Rebuild only the shaders | `DM_GAME=<id> packer/dmsh_build.py` (after a chain change: `dmsh_chain.py --header` first) | the chain procedure in [AGENTS.md](../../AGENTS.md); [04](04-graphics.md) |
| Run with scripted input | `DM_KEYS` (button presses at fixed seconds or frames), `DM_CTL` (presses, screenshots and dumps while it runs), `DM_REC` (records what the player does as `DM_KEYS` steps, to replay a bug report's path or make a route) | [05, Scripted input](05-debugging.md#scripted-input-and-thread-scheduling) |

Start Mac runs with the Metal performance HUD (`DM_METAL_HUD=1`). A new title starts from the [checklist](README.md#checklist-for-a-new-title) and [03](03-bringup.md).

## 2. When something is wrong

1. Search the [symptom index](symptoms.md) for the `[RED]` line, abort text or what you see; it leads to the reference entry and the games it was found on.
2. Crashes: the host's `CRASH sig=…` report, the macOS crash report, lldb scripts, Ghidra / objdump on the rewritten modules: [05](05-debugging.md#reading-a-crash-report).
3. Hangs and threads: `DM_WATCH=<s>` / `DM_WATCH_STALL=<s>` dump every thread ([03, Reading the log](03-bringup.md#reading-the-log)); `DM_THR=1`, `DM_SVC=1`, `DM_FS=1` log thread SVCs, memory SVCs and file opens; `sample` / `xctrace` name the guest threads during a hitch ([05](05-debugging.md#scripted-input-and-thread-scheduling)); `DM_HLECOUNT=<file>` counts every HLE function and SVC the game called.
4. Guest state without a debugger: `DM_PROBE` and its watch and heap variants ([05](05-debugging.md#probes-without-a-debugger-dm_probe)).
5. Wrong picture: `DM_NVN_SHOT` screenshots, `DM_NVN_PASSDUMP` (every pass, its attachments, bindings and draw state), `DM_NVN_TEXDUMP` / `DM_NVN_TEXSNAP` (render targets as PNG), `DM_NVN_CBDUMP` (uniform buffers, vertex streams), `DM_NVN_HILITE` / `DM_NVN_DEPTHOVR` / `DM_NVN_SKIP_FS` (isolate a draw), `DM_NVN_KEYDUMP` and `DM_NVN_MAGSCAN` on the phone: [04, Diagnostic switches](04-graphics.md#7-diagnostic-switches-host) and [05, Intermittent rendering glitches](05-debugging.md#intermittent-rendering-glitches).
6. Slow frames: the `[longframe]` lines and the hitch dump (`DM_HITCH_DUMP`), pipeline compile waits ([05](05-debugging.md#pipeline-compile-waits)), GPU time per pass (`DM_NVN_GPUPROF`, `DM_AB` A/B phases, `DM_GPU_CAPTURE` for Xcode; read with `packer/gpuprof.py`): [05, GPU time on the device](05-debugging.md#gpu-time-on-the-device). Attachment traffic: `packer/tbdr_*.py` over a pass dump.
7. Memory: the host's memory line, `footprint`, `vmmap`, `DM_NVN_ALLOCPROF=1`: [05, Memory growth](05-debugging.md#memory-growth).
8. Shaders: `packer/shader_regressions.py` (shaders that built in the previous chain and fail now), `DM_NVN_SHDUMP` (programs missing from the map), the offline link check ([05](05-debugging.md#offline-pipeline-link-check)).
9. On the phone: switches in the app's `env.txt`, results in its `files/logs/` ([Diagnostic switches](../development/android/TESTING.md#diagnostic-switches)); on an iPhone, `Documents/env.txt` and `Documents/log.txt` ([05, On-device diagnostics](05-debugging.md#on-device-diagnostics-ios)).
10. Game updates and fixed addresses: `mistel-cli recomp port-update`, `packer/nso_fnmap.py`, `nso_syms.py`, `insn_census.py`, `sdis.py`, `nso2elf.py` ([Tools](../development/development.md#tools-packer)).

## 3. Measuring

`scripts/bench.py <id>_build --route <name>` runs a route of the profile's `bench.tsv` from a fixed save and gives frame-time percentiles, GPU time and screenshots; variants (`--variant`) compare two hosts, shader libraries or sets of switches in one invocation, which is the only comparison it supports ([A benchmark on the Mac](../development/development.md#a-benchmark-on-the-mac)). Power and energy per frame: [Power](../development/development.md#power). Pass `--lock <file>` when other agents or people measure on the same Mac: the lock is held only while a game runs, and heavy builds should wait for it.

## 4. The upstream regression harness: `scripts/regress.py`

nxnative's `scripts/regress.py` compares a baseline revision with a candidate on every game the Mac has a `--platform mac` build of: shader builds, a boot along each profile's `smoke.tsv` route, frame captures. It runs the Metal host, so it checks the Mac path, not Android: Banana Native does not require it for a pull request. `regress.py chain`, which compares each shader's translation, can still help after a change to the shared front half of the chain. Full description: [The regression harness](../development/development.md#the-regression-harness).

## 5. Which games a change can reach

`python3 scripts/regress.py impact <base>..<head>` maps a change to the games whose usage manifests (`games/<id>/usage.tsv`) name what it touches. It reads only the repository's history and the committed manifests, so it needs no game files and no Mac build. Use it to choose which games to play on the phone.

## 6. Continuous integration

`.github/workflows/peanuts.yml` runs on every pull request: `tests`, the importer tests, the profile checks and `scripts/pr_checks.sh` (the Python tool tests of `packer/tests` on the head against the merge-base) ([Continuous integration](../development/development.md#continuous-integration)). `.github/workflows/fuzz.yml` fuzzes the file parsers nightly from synthetic seeds; a change to a parser in `romfs.py`, `nacp.py`, `shader_split.py` or `uepak.py` can run its harness locally (`packer/fuzz/fuzz_<parser>.py --time 300`). The phone runs, `profile_guess.py --check` and the translator tests with `DMSH_TEST_METAL=1` / `DMSH_TEST_GPU=1` stay local.

## 7. Before you open a pull request

By what the change touches (the largest that applies):

- **Docs only:** `python3 -m unittest packer/tests/test_docs.py`; after a change to `peanuts-docs/reference`, `python3 packer/docs_symptoms.py`; after editing `peanuts-docs/images/gallery.tsv`, `python3 packer/docs_gallery.py` (also resolves conflicts inside the generated gallery of `peanuts-docs/reference/nxnative.md`).
- **A Python tool or script** (`scripts/`, the tools under `dm/`): the ratchet `lint-python.yml` runs, ruff and pyright with no new finding: `<venv>/bin/python3 packer/lint_python.py`, from a venv with `.github/requirements/lint.txt` installed, kept on the drive of the NSP folders, not in the home folder ([Continuous integration](../development/development.md#continuous-integration)). The system Python has neither tool, and the check stops at a `[RED]` line there: that is not a pass. A generated page (`docs_*.py`) is compared in CI on a clean checkout, so it must not read untracked or git-ignored files such as `engine/host/gen`.
- **One game's profile, kit, or note** (`games/<id>/`): the Python tool tests; a full shader build of that game (and its Android library) after a change to its shader inputs; the game on the phone ([Checking a change for Android](#checking-a-change-for-android)), with numbers when the change is about speed; the finding in the game's note ([AGENTS.md](../../AGENTS.md)); and for portable `.pnk` kits, `mistel-cli check-patches <project-dir> [--dump <dir>] --json`, `mistel-cli export peanuts <project-dir> -o <out.pnk> --dry-run --json`, `mistel-cli verify-kit <file.pnk> [--dump <dir>] --json`, and `pnk-check probe <kit.pnk>`.
- **The host, the chain, the tools or the launcher** (`engine/host`, `engine/gfx`, `packer`, `packer`, `android`, `scripts`): everything above, the unit tests (`make -C engine/host/tests GAME=<id> run`, `make -C engine/gfx/tests GAME=<id> run`), `dmsh_chain.py --header` and `vk_android_build.py --header` after a chain change, and phone runs on the games the change most likely reaches, on the system driver and on Turnip ([Checking a change for Android](#checking-a-change-for-android)); name the games and why you chose them: the others are unchecked.
