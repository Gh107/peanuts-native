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

`python3 scripts/testlab.py run --level 1` adds Rust formatting, tests and clippy, the `desktop-host` `native-replay` build (needs a C compiler), the `tests/test_*.py` loop, the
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
`--features native-replay`. The desktop lane workflow YAML is proposed in the PR text; `.github/workflows/` does not contain it.
`cargo build/test --workspace` and `scripts/rust_core_gate.py` build `desktop-host` without the feature, so they compile no C replay and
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

### Validate tester reports

`python3 scripts/testlab.py validate-report <path>` checks a tester's `peanuts-conformance/2` report. `<path>` may be a
`conformance-report.json`, a `conformance-report.zip`, or a folder of report JSON and zip files. Zips are untrusted
input: entries with absolute paths, `..`, drive paths, control characters, symlinks or non-regular files, and entries
over the entry-count or format caps are rejected before any report is judged; entries that are extracted (`.json`) are
also capped on per-file bytes, total bytes and compression ratio, while other entries such as logs are ignored.
Extracted files are written under generated names (`report-0001.json`, ...) in a temporary folder that is removed
afterwards; the entry name is only the display label. Folder walks skip symlinks and are capped at 64 files. A
malformed report, a zip that fails a check (including a corrupt deflate stream, an entry name that is not valid UTF-8,
an encrypted or unsupported-compression entry, or a truncated archive), an unreadable input or an invalid format prints
`overall: INVALID (<reason>)` and never a traceback. Any exception while reading an untrusted archive or input file is
reported as `INVALID` with exit code 2. One bad zip in a folder does not hide the other reports: each bad input gets
its own `INVALID` block and the good reports are still judged; the overall exit code is 2 if any input is invalid.

Each report gets a short verdict block: device (model, SoC, GPU, backend, driver, RAM, memory class), build
(`app_version` and `commit`; a missing commit prints `no commit`), suite count against `tests/conformance/scenarios.toml`
(unknown ids or stale versions are flagged as `stale suite`; a scenario marked `new` that neither the report nor the
device's own baseline has is named as `not asked` and is no reason to), the baseline used, verdict counts from the same budget and
tracked-metric rules as `rejudge`/`compare`, non-PASS scenarios with their metrics, labels (device or desktop,
`simulated`, `injected=<name>`, `headless`) and an `overall:` line of `OK`, `ATTENTION (<reasons>)` or `INVALID`.
`memory_class_mb: -1` prints and labels `headless`; it is not a failure. Fingerprint fields (`ram_total_mb`,
`memory_class_mb`, `thermal_status_start`, `charging`), app version and commit being absent are attention reasons, as
are simulated-only reports, injected reports, desktop/software reports and stale suites. A report is compared with
`tests/conformance/baselines/<device_key>.json` only when its model and backend match a row in
`tests/testlab/certified.tsv`; otherwise the block says `no baseline for this device class` and does not fail.
Desktop reports accept `vulkan_impl` tags `software:*` and `translation:moltenvk`; any other tag is shown verbatim and
flagged. Display strings flatten control characters and strip Unicode format (including bidi) characters, and each
printed field value is capped at 200 characters with `...`. Labels are file names only (a zip entry is
`archive.zip:report.json`), never local paths, and are capped at 120 characters with `...`. The text block is wrapped
in a fenced `text` code block (`` ```text ``), using a longer fence when a value contains backticks, so a pasted block
stays intact. The output is written as UTF-8 (stdout and stderr are reconfigured, and the Rust binary gets a UTF-8
environment) so
non-ASCII device names work on Windows consoles.
`--format tsv` prints a header and one row per report for the validation pages; `--format md` prints a markdown table
with the nine columns used in
[`validation/mali.md`](core/validation/mali.md): `Device`, `SoC / API / Hz`, `GPU & Driver`, `Wave`, `Result`,
`` `bcn_mask` / Mem Strategy ``, `` `perf.soak` FPS (CPU / GPU ms) ``, `` `mem.leak_10k` RSS Delta `` and
`` `fg.chain_smoke` Delta ``. Markdown cells escape Markdown punctuation and HTML (`&`, `<`, `>`). GitHub links
mentions and issue references after the Markdown escapes are resolved, so `@`, `#` and the dash of `GH-<n>` are written
inside `<span>`, and the `:` of `://` and the `.` of `www.` are backslash escaped: a report value renders as plain text,
with no mention, issue link or autolink. `--scenarios` and `--known-dir` override the default rule and known-failure
files.

Exit codes are 0 when every report is `OK` or `ATTENTION` only, 1 when any report has a `NEW-FAIL`, `NEW-SKIP` or
`REGRESSION` (a budget or status failure counts with or without a baseline; a scenario missing from an unfiltered
report is a `NEW-FAIL`; `NEW-SKIP` matches `compare`), and 2 when any input is invalid (bad JSON, bad zip, unsafe path,
wrong format or an oversized report). A failing run still prints `overall: ATTENTION`, with the failing counts in its
reason (for example `ATTENTION (new failures: NEW-FAIL=1)`); exit code 1 is the failure signal. Tests and small
synthetic fixtures live in `tests/test_testlab_ingest.py` and `tests/testlab/fixtures/validate_report/`.

A worked example uses the synthetic fixture in the repository:
`python3 scripts/testlab.py validate-report tests/testlab/fixtures/validate_report/report.json` prints

```text
report: report.json
device: model=Synthetic Validation Phone | soc=Tensor G7 | gpu=PowerVR D-Series DXT-48-1536 MC1 | backend=PowerVr | driver=PowerVR D-Series Vulkan Driver | ram=11544 MB | memory=headless
build: app=0.2.2.1 | commit=c0368e3d2
suite: 17/17 scenarios (match registry)
baseline: none (no baseline for this device class)
counts: KNOWN=0 NEW-FAIL=0 FIXED=0 NEW-SKIP=0 REGRESSION=0 REGRESSION?=0 PASS=17 SKIP=0 NOT-RUN=0
non-pass: none
labels: device, headless
overall: OK
```

The counts and versions above are the fixture's; a real report shows its own.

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

`--inject slow` sleeps for 16 ms per submission inside the recording timer. Check for a
`perf.soak` regression in `cpu_frame_ms` against a clean baseline even when GPU time and FPS stay flat.

The device runner compares a report with `tests/conformance/baselines/<device_key>.json` when that file exists. A
run whose scenario or device matches a known failure in `tests/conformance/known/` is reported as `KNOWN`; charging
differences only warn, while a `performance_mode` mismatch or thermal throttling turns a tracked regression into
`REGRESSION?`. A crash of `nxconformance` without a report is a `NEW-FAIL` for the device run. A committed baseline
records the app version and the commit it was built from, and its `.state.json` sidecar the device state it was
captured in.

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
