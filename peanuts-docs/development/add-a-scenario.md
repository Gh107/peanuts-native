# Adding a conformance scenario

The conformance suite (`engine/gfx/vk_android/vka_conformance.c`, run by `app/host/nxconformance.c`) emits a
`peanuts-conformance/2` report. `scripts/testlab.py` judges that report off-device against
`tests/conformance/scenarios.toml`, the known-failure lists and the device baselines. This guide is the end-to-end
checklist: write the scenario, emit metrics, declare budgets, add known entries, re-baseline a device, and prove the
scenario catches a bug with a compile-time injection.

New logic goes in Rust, exposed through a thin C ABI; C is only for the harness in `vka_conformance.c` (the
scenario's `run_*` function, command recording and metric fields). `crates/conformance` is the off-device judge
and has no C ABI or link into `libnxhost.so`; unless you add that wiring, put the scenario's check logic in an
existing Rust crate that already has a C ABI and is linked into the host (`crates/rt-gpu-hal` is the one the host
already links; `gfx.clear.readback` is its first direct use from `vka_conformance.c`). Export the function through
`engine/include/pn_gpu_hal.h`, regenerated from `crates/rt-gpu-hal` with `cargo install cbindgen` once and
`cbindgen --config cbindgen.toml --crate rt-gpu-hal --output ../../engine/include/pn_gpu_hal.h`. Guard the call with
the crate's `PN_HAS_*` macro and return `CONF_SKIP` when the Rust library is not
linked so the C file still compiles standalone. Do not add a new `.c`, `.cpp` or `.h` file under `engine/` or
`app/host/`: `scripts/check_no_new_c_subsystems.py` rejects that. Keep all messages in English and never commit a
device serial or local path.

## 1. Write the scenario

- Put new logic in Rust in the linked crate with a C ABI, then add a new `static conf_status_t run_<name>(ANativeWindow
  *w, conf_res_t *out)` function to the existing `engine/gfx/vk_android/vka_conformance.c` and call it from there.
  Edit existing C files only; do not add a new `.c`, `.cpp` or `.h` file.
- Add or reuse fields in `conf_res_t` and `metrics_mask` bits in `vka_conformance.c`; register the scenario in
  `k_scenarios[]` with `id`, `version`, `category`, `description` and its run function. Start with `ensure_vka(out)`
  so a device without Vulkan reports `SKIP`. `metrics_mask` bits 0..31 are already used by the existing scenarios;
  start new bits at `1ull << 32`.
- Keep the on-device numeric limits as literals in the C run function (for example `out->diff > 1`), even when the
  Rust helper also checks them: `c_limits_match_scenarios_toml` in `crates/conformance/tests/judging.rs` reads the
  literal from the C function body to compare it with `scenarios.toml`.
- Size the command buffer from the sum of the scenario's `conf_rec` records (`4096` is the common value);
  `conf_rec` returns `NULL` on overflow.
- Return `CONF_PASS`, `CONF_FAIL`, `CONF_SKIP` or `CONF_PASS_FALLBACK`; put a short human-readable result in
  `out->detail` and the measured values in the metric fields. Set `out->path` and `out->simulated` when the scenario
  is a fallback path.
- Emit metrics in `jmetrics()`: every result has `"metrics": { ... }`. Use JSON numbers only (booleans as `0`/`1`),
  snake_case names and unit suffixes where there is a unit: `_mb` (MiB), `_b` (bytes), `_ms`, `_c` (degrees C), `_w`
  (watts). Emit a key only when its measurement was actually reached; omit unmeasured metrics rather than writing `0`.
  Keep the report schema string `peanuts-conformance/2` and scenario `version = 1` while only adding metrics.

## 2. Declare budgets

Add one table per scenario to `tests/conformance/scenarios.toml`:

```toml
[scenario."my.scenario"]
version = 1
source = "engine/gfx/vk_android/vka_conformance.c:run_my_scenario"
budgets = [
  { metric = "bad_count", eq = 0 },
  { metric = "rss_delta_mb", max = 8.0 },
  { metric = "kept", eq = 3, when = { feature_on = 1 } },
]
tracked = [
  { metric = "fps_avg", better = "higher", regress_pct = 10, spread_cap_pct = 30 },
  { metric = "cpu_frame_ms", better = "lower", regress_pct = 15, spread_cap_pct = 30 },
]
```

A budget rule needs `metric` and at least one of `min`, `max` or `eq` (inclusive); `when` applies it only when all
listed metrics equal the given values. `tracked` rules compare against the same device key's baseline, never an
absolute number. `spread_cap_pct` is optional on a tracked rule; it caps the tolerance widened by the baseline's
repeat spread and defaults to 30. A row whose status is `SKIP` is never budget-judged. Keep the numbers in
`scenarios.toml` equal to the on-device limits in `vka_conformance.c`; `c_limits_match_scenarios_toml` in
`crates/conformance/tests/judging.rs` extracts each numeric limit from the C function and compares it with the
matching budget. Do not raise a budget to make a failing scenario pass: fix the code or record a known failure.

An optional `env = { DM_* = "value" }` table sets `DM_*` switches for that scenario's own process only: keys
`DM_[A-Z0-9_]+`, values non-empty printable ASCII without whitespace up to 128 bytes; the report row shows the
applied env and `validate-report` and `compare` fail a row whose env differs from the registry.

A scenario that can set its own state in-process should do so rather than use `env`: a process-wide switch read once
at start-up cannot be scoped to one scenario in a shared run, and a row with `env` needs a separate process in testlab
while the plain conformance run does not apply it.

Adding a scenario also touches the conformance test fixtures and callers that hardcode the scenario list:

- `ALL_IDS`, `metric_sets()` and the `c_limits_match_scenarios_toml` checks in
  `crates/conformance/tests/judging.rs`; the counts and ids in `tests/runner_cli.rs` and
  `tests/state_combine.rs`; the tests derive the scenario count from `scenarios.toml`, so
  `cargo test -p conformance` flags only the places that still name a new id.
- One result row for the new scenario in both committed baseline reports under `tests/conformance/baselines/`
  (the tests load them as report fixtures), in the same shape the device run emits.
- The expected CLI outputs under `crates/conformance/tests/golden/`: regenerate them with
  `UPDATE_GOLDEN=1 cargo test --manifest-path crates/Cargo.toml -p conformance --test golden` and review the diff.
- The scenario-count assertions in `tests/test_testlab_*.py` (legacy `9/9` warnings, `PASS=`, `NOT-RUN=`,
  `len(...)`, certified summary text); derive them from the report or the scenario loader instead of typing 9.
- `peanuts-docs/development/core/conformance.md` describes the scenario registry and per-scenario list; update it
  when the scenario ids change.

## 3. Add known entries

Known failures live in `tests/conformance/known/<device_key>.tsv`; `any.tsv` applies to every device.
`device_key` is the lowercased `driver_profile` plus `-sim` when the report has a simulated result (`qualcommstock`,
`qualcommstock-sim`, `turnip`, and so on). The file is tab-separated with five columns:

```text
scenario_id	version	expect	issue	note
mem.leak_10k	1	FAIL	https://example.invalid/issue/1	known allocator leak
```

`expect` is `FAIL` or `SKIP`; use `-` when there is no issue URL. `#` comments and a header row are allowed. A listed
failure is reported `KNOWN` and does not fail the run; a listed failure that now passes is `FIXED` and should be
removed from the list.

## 4. Re-baseline a device

A device run compares the new report with `tests/conformance/baselines/<device_key>.json` and its
`.state.json` sidecar. Run it in the baseline's device state, normally with `--match-baseline-state`, which sets the
baseline `performance_mode` for the run and restores the original value afterwards. Keep the phone in the
performance_mode you found it in, do not commit a serial, and never mix real and simulated baselines.

For a new scenario with no `tracked` rules, a full `--save-baseline` is not required: run the scenario on the device,
then copy just its result row from the saved report into both baseline files so the fixture stays complete. Only
re-baseline every row with `--save-baseline` when all values are meant to move, and update the tests that assert the
previous baseline numbers when you do. Recount the baseline's `summary` (`passed`, `passed_fallback`, `failed`,
`skipped`) for the new rule when you copy its row.

`run --device` defaults to `--repeat 3`: it records medians and each tracked metric's spread (`spread_pct`),
widening the regression tolerance to `min(max(regress_pct, 2 x baseline spread), spread_cap_pct)`. `spread_cap_pct`
is declared per tracked rule in `tests/conformance/scenarios.toml` and defaults to 30 when omitted; a reason whose
tolerance the cap lowered says `tolerance capped at X%`. An explicit `--repeat 1` is a quick single-run check:
a tracked-metric regression is reported as `REGRESSION?` with exit 2 and
`single run: rerun with --repeat 3 to confirm`; budget failures stay `NEW-FAIL` with exit 1. Device state differences
show as `WARN` lines: charging is informational and never softens a verdict; only a `performance_mode` mismatch or
thermal throttling turns a tracked regression into `REGRESSION?`. `--save-baseline` copies the report and state
sidecar into `tests/conformance/baselines/` only when the run exits 0; a run with `NEW-FAIL`, `NEW-SKIP`,
`REGRESSION` or `REGRESSION?` is refused and the existing baseline stays unchanged. When a tracked metric's spread
in the report being saved would derive a tolerance above `spread_cap_pct`, `--save-baseline` prints a
`testlab: warning:` line and adds it to the baseline note so the wide-spread baseline can be recaptured; the cap
still applies if it is saved. A crash of `nxconformance` without a report is reported as `NEW-FAIL` with exit 1. A
scenario declared in `scenarios.toml` but absent from an unfiltered report is `NEW-FAIL`; with `--filter` set the
absent scenarios are listed as `NOT-RUN` and do not affect the exit code, while an empty report or a filter
matching nothing exits 2.

```sh
python3 scripts/testlab.py run --device [<serial>] --match-baseline-state
python3 scripts/testlab.py run --device [<serial>] --sim-mali --match-baseline-state
python3 scripts/testlab.py run --device [<serial>] --sim-mali --match-baseline-state --save-baseline
python3 scripts/testlab.py run --device [<serial>] --repeat 1 --match-baseline-state
```

Check reports with:

```sh
python3 scripts/testlab.py compare build/testlab/reports/<report>.json --baseline tests/conformance/baselines/<key>.json
python3 scripts/testlab.py rejudge build/testlab/reports/<report>.json
python3 scripts/testlab.py matrix build/testlab/reports/
```

Injected reports print `[injected=<name>]` on compare/rejudge verdict lines and counts lines and in the matrix's
`injected` column; `--json` carries `"injected"`. An injected report is never a baseline: `--save-baseline` with
`--inject` is refused, and passing an injected report as `--baseline` exits 2.

## 5. Prove the scenario catches a bug

Inject a deliberate regression into the real engine code the scenario exercises, not into the scenario's checking
code. Put it in an existing engine file behind `#ifdef TESTLAB_INJECT_<NAME>`, so a default build compiles unchanged,
defines no `TESTLAB_INJECT_*` macro and reads no runtime environment variable. The `TESTLAB_INJECT` CMake option in
`app/host/CMakeLists.txt` is a string defaulting to empty; a name such as `leak` adds `-DTESTLAB_INJECT_LEAK=1` to
`nxhost` and `nxconformance`.

```sh
python3 scripts/testlab.py run --device [<serial>] --inject leak --match-baseline-state
python3 scripts/testlab.py run --device [<serial>] --sim-mali --inject bcn --match-baseline-state
```

`--inject <name>` validates the name (`leak`, `slow`, `bcn`, `clear`), builds into a separate directory
`build/testlab/android-inject-<name>` so the normal build is never overwritten, and writes `injected=<name>` into the
report's state sidecar. `--save-baseline` with `--inject` is refused with exit 2, and an injected report cannot be
passed as `--baseline`. Device runs already default to `--repeat 3`, which is what a tracked metric such as
`perf.soak` `fps_avg` needs.

To add a new injection name, put the guarded code (`#ifdef TESTLAB_INJECT_<NAME>`) in an existing engine file, add
the lowercase `<name>` to `INJECTIONS` in `scripts/testlab/paths.py`, list it in the `--inject` help in
`scripts/testlab/cli.py`, the CMake `TESTLAB_INJECT` help in `app/host/CMakeLists.txt` and
`peanuts-docs/development/testlab.md`, and update the name/guard assertions in `tests/test_testlab_inject.py`.
The build reads the name from `--inject` and passes
`-DTESTLAB_INJECT_<NAME>=1` to `nxhost` and `nxconformance`; `scripts/testlab/device.py` validates it against
`INJECTIONS` before touching the device.

Run every injection on both configurations. A path-specific bug must be caught only where its code runs: for example
the BCn fallback injection makes `tex.rgba_bcn` fail with `bc1_max_diff > 2` on simulated Mali while stock with
native BCn passes. Record each run's verdict lines, counts, exit code and key metric against its budget or baseline
under `build/testlab/results/` with `RESULTS.md` holding the clean plus injection matrix and the exact commands. If an
expectation does not hold, report it rather than tuning a budget to hide it.

## Run the checks

```sh
python3 scripts/testlab.py run --level 0
python3 -m unittest -v tests/test_testlab_*.py
python3 scripts/check_no_new_c_subsystems.py
python3 -m unittest -v tests.test_conformance_apk.ConformanceApkTests.test_ndk_clang_syntax_checks
```

`--level 0` runs the testlab unit tests, no-new-C, hotpath, reflection and CRLF guards, and conformance input
validation. The NDK clang check needs an Android NDK (`ANDROID_HOME` or `~/Android/Sdk`); run the device checks with
`testlab.py doctor` reporting `adb` OK.

`rust_core_gate.py`, `run --level 1` and `cargo test --workspace` run the Rust golden parity tests, which need a
Python with the `capstone` and `lz4` modules. Set `PYTHON=<that python>` when invoking
`scripts/rust_core_gate.py` directly, and `TESTLAB_PYTHON=<that python>` for `scripts/testlab.py`; `doctor` reports
the interpreter it will use as `lz4_python`. Set `ANDROID_HOME` (or `ANDROID_SDK_ROOT`) to the SDK for
`test_ndk_clang_syntax_checks`, which otherwise skips.
