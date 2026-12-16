# Testlab

`scripts/testlab.py` is the local check for the repository and the conformance reports. It runs on an x86_64 Linux
checkout.

## Doctor

`python3 scripts/testlab.py doctor` lists each capability as `OK`, `MISSING` or `WARN` with a fix hint. It exits 0
when levels 0 and 1 can run and 2 otherwise.

## Host test levels

`python3 scripts/testlab.py run --level 0` is the fast check: the testlab unit tests, the no-new-C,
copyright, game-ID, core-purity, hotpath, reflection and CRLF guards, the conformance scenarios and
known-file validation, and `scripts/rust_core_gate.py` when that script is present.

`python3 scripts/testlab.py run --level 1` adds Rust formatting, tests and clippy, the `tests/test_*.py` loop, the
importer ctest and runtime profile checks. It needs a Python interpreter with the `capstone` and `lz4` modules for
the Rust golden parity tests: set `TESTLAB_PYTHON=/path/to/python3` to an interpreter that has both, or create
`.venv` with `python3 -m venv .venv && .venv/bin/pip install capstone lz4`. Without one the run exits 2 as an
environment problem, and `doctor` reports the missing interpreter. Known failures live in
`tests/testlab/host-known.tsv`. A machine-specific failure can be recorded in an untracked
`build/testlab/host-known.local.tsv` with the same four columns; the two files are merged at run time. An entry
that now passes is reported as `FIXED` and removed from the list.

## Coverage

`python3 scripts/testlab.py coverage [--json]` prints, without a phone or GPU, the static NVN entry-point
coverage (`engine/gfx/nvn/names.txt` known names; `NVN` / `NVN_NOPROTO` definitions in
`engine/gfx/nvn/hle_nvn.c` implemented; its `g_nops` table deliberate no-ops; the rest unimplemented) and the
switch-to-profile census. The census lists the `DM_*` / `DMSH_VK_*` env switches named by each profile's
`game.tsv` rows (`option`, `option_patch`, `fastboot_env`, `game_env`) and the profile keys set away from
their `games/game.py` defaults, with the profiles that use each. The text output puts the summary counts
first; every list is sorted, and `--json` emits the same data plus the sorted NVN name lists. `--root DIR`
inspects another checkout. "Implemented" means a non-stub `NVN` / `NVN_NOPROTO` definition exists; its body
may be empty or return a constant, so it does not guarantee the feature works. The counts describe the source
files statically: two NVN definitions are under `#if defined(__ANDROID__)` and the runtime reports semantic
implementations plus the empty `g_nops` together. Tests: `tests/test_testlab_coverage.py`.

## Desktop level 2

`python3 scripts/testlab.py run --level 2` builds `desktop-host` and replays the default three conformance
scenarios (`hal.probe`, `hal.adaptive`, `mem.alias`) on Mesa's lavapipe software Vulkan driver. It needs `cargo`
on `PATH` and a lavapipe ICD, by default
`/usr/share/vulkan/icd.d/lvp_icd.json` from the `mesa-vulkan-drivers` package. Pass `--icd PATH` or set
`TESTLAB_ICD` to use another lavapipe ICD; a relative path is resolved against the caller's directory, and
`desktop-host` receives the resolved path in `VK_ICD_FILENAMES`. The run exits 2 when the ICD or `cargo` is
missing, when the Vulkan device is not a known software driver, when no scenario matches, or when an explicit
`--filter` is empty; otherwise it exits with `desktop-host`'s code (1 for a failing scenario, 128 plus the signal
for a crash). Reports are written to `build/testlab/reports/desktop-<sha>-<timestamp>.json` and logs to
`build/testlab/logs/`.

The C replay is an opt-in Cargo feature, `native-replay`: level 2 builds `desktop-host` with
`--features native-replay`, and the desktop lane workflow enables it through this command. `cargo build/test
--workspace` and `scripts/rust_core_gate.py` build `desktop-host` without the feature, so they compile no C replay and
need no Vulkan or Linux desktop headers on any host while still building and testing the pure Rust CLI (argument
and filter parsing, report validation and tagging, and path guards). A `desktop-host` binary built without the
feature prints a clear `native-replay` error and exits non-zero; it never falls back to a fake pass.

A desktop report carries `platform: "desktop"`, `vulkan_impl: "software:<driver>"` (for example
`"software:llvmpipe"`), and a `device_key` derived from the Vulkan device (`llvmpipe`). Desktop runs are
correctness-only: they are never device evidence and cannot be saved or used as a device baseline. `compare`,
`rejudge`, `combine` and `judge-run` refuse to mix desktop reports with device reports or device baselines, and
`combine --output` and `desktop-host --out` refuse a path that resolves (relative paths, symlinks and dangling
symlinks included) into a `baselines` directory or `tests/testlab`; `desktop-host` refuses before removing or
writing an old report at `--out`. `matrix` lists
desktop reports in a separate `Desktop/software` table, not among real or simulated devices. The proposed
workflow (in the PR text, for a maintainer to add as `.github/workflows/desktop-lavapipe.yml`) would run this lane as an
informational job (`continue-on-error: true`) and upload the report artifact; it is not a device check and never
gates a pull request.

## Conformance reports

`python3 scripts/testlab.py compare <report.json> [--baseline <report.json>]` judges a saved
`peanuts-conformance/2` report, optionally against a baseline. `python3 scripts/testlab.py rejudge <report.json> ...`
judges reports without a baseline. The verdict table, exit codes and the scenario budgets are in
[crates/conformance/README.md](../../crates/conformance/README.md) and `tests/conformance/scenarios.toml`.

Every run prints one `VERDICT  name  reason` line per step or scenario, a `logs:` line and a final `counts:` line.
Exit codes are 0 for a clean run, 1 for a new failure or regression and 2 for an environment or input problem. A fix
comes with a test that failed before it and passes after it.

## Device runs

`python3 scripts/testlab.py run --device [<serial>]` builds `nxconformance` and `libnxhost.so` with the Android NDK
and Cargo, pushes them to the device and runs the conformance suite over adb. When one device is attached the serial
can be omitted. `--repeat N` runs the suite N times back to back and combines the medians and spread blocks; the
default is 3, and `--repeat 1` is a quick check whose tracked-metric regression is `REGRESSION?` with exit 2.

`--sim-mali` sets the `DM_VK_FORCE_SHADOW`, `DM_VK_FORCE_BCN_FALLBACK` and `DM_VK_FORCE_NO_NULL_DESC` flags.
`--filter <prefix>` runs only the matching scenarios. `--inject <name>` builds with a compile-time
`TESTLAB_INJECT_<NAME>` injection (`leak`, `slow`, `bcn` or `clear`) in `build/testlab/android-inject-<name>`, writes
`injected=<name>` into the report sidecar and labels verdicts `[injected=<name>]`; an injected report cannot be used
as a baseline and `--save-baseline` with `--inject` is refused. `--match-baseline-state` sets the device `performance_mode` to
the value in the baseline sidecar for the run and restores the original value afterwards. `--save-baseline` copies
the report and its state sidecar to `tests/conformance/baselines/<device_key>.json` only when the run exits 0, and
warns when a tracked metric's spread would derive a tolerance above `spread_cap_pct` so the baseline can be
recaptured. Reports are written under `build/testlab/reports/` and logs under `build/testlab/logs/`.

The device runner compares a report with `tests/conformance/baselines/<device_key>.json` when that file exists. A
run whose scenario or device matches a known failure in `tests/conformance/known/` is reported as `KNOWN`; charging
differences only warn, while a `performance_mode` mismatch or thermal throttling turns a tracked regression into
`REGRESSION?`. A crash of `nxconformance` without a report is a `NEW-FAIL` for the device run. The committed RP6
baselines are report fixtures without a build `commit` field; live device reports record the commit they were built
from.

## Matrix and certified devices

`python3 scripts/testlab.py matrix <report.json or dir ...>` renders a markdown table of saved reports, with real and
simulated runs in separate tables, desktop/software runs in their own table labelled not device evidence, and an
`injected` column.

`tests/testlab/certified.tsv` lists the certified device keys, models, GPUs, drivers, RAM, owners, performance modes
and notes. `python3 scripts/testlab.py run --level 0` validates its rows together with `scenarios.toml`,
`tests/conformance/known/` and the host-known files.

## Adding a scenario

To add a conformance scenario, declare its budgets, record a known failure, refresh a device baseline, or prove a
scenario catches a bug with a compile-time injection, follow [add-a-scenario.md](add-a-scenario.md).
