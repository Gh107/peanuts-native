# Adding a conformance scenario

The conformance suite (`engine/gfx/vk_android/vka_conformance.c`, run by `app/host/nxconformance.c`) emits a
`peanuts-conformance/2` report. `scripts/testlab.py` judges that report off-device against
`tests/conformance/scenarios.toml`, the known-failure lists and the device baselines. This guide is the end-to-end
checklist: write the scenario, emit metrics, declare budgets, add known entries, re-baseline a device, and prove the
scenario catches a bug with a compile-time injection.

New logic goes in Rust under `crates/conformance`, exposed through a thin C ABI; C is only for the existing
scenarios in `vka_conformance.c`. Do not add a new `.c`, `.cpp` or `.h` file under `engine/` or `app/host/`:
`scripts/check_no_new_c_subsystems.py` rejects that. Keep all messages in English and never commit a device serial
or local path.

## 1. Write the scenario

- Put new logic in Rust in `crates/conformance` (or an existing Rust crate with a C ABI), then call it from the
  existing C scenario function in `engine/gfx/vk_android/vka_conformance.c`. Edit existing files only.
- Add or reuse fields in `conf_res_t` and `metrics_mask` bits in `vka_conformance.c`; register the scenario in
  `k_scenarios[]` with `id`, `version`, `category`, `description` and its run function. Start with `ensure_vka(out)`
  so a device without Vulkan reports `SKIP`.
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

`--inject <name>` validates the name (`leak`, `slow`, `bcn`), builds into a separate directory
`build/testlab/android-inject-<name>` so the normal build is never overwritten, and writes `injected=<name>` into the
report's state sidecar. `--save-baseline` with `--inject` is refused with exit 2, and an injected report cannot be
passed as `--baseline`. Device runs already default to `--repeat 3`, which is what a tracked metric such as
`perf.soak` `fps_avg` needs.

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
