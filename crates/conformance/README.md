# conformance

Conformance report judge for `peanuts-conformance/2` reports, used by
`scripts/testlab.py`.

This crate is the oracle for off-device verdicts on `peanuts-conformance/2`
reports: it loads reports, `scenarios.toml` budgets and tracked rules, known
failure TSV files, and device state sidecars, then applies the verdict table,
exit codes and text output below. It also combines back-to-back reports with
the median and spread blocks that `--repeat` needs.

## CLI

The `conformance-judge` binary takes the arguments `scripts/testlab.py`
forwards:

```sh
conformance-judge compare <report.json> [--baseline <report.json>]
                          [--scenarios <scenarios.toml>]
                          [--known-dir <known-dir>] [--json] [--single-run]
conformance-judge rejudge <report.json>... [--scenarios <scenarios.toml>]
                          [--known-dir <known-dir>] [--json] [--single-run]
conformance-judge combine <report.json>... [--scenarios <scenarios.toml>]
                          [--output <combined.json>]
conformance-judge judge-run <report.json>... --combined <combined.json>
                          [--baseline <report.json>] [--pre-state <json>]
                          [--scenarios <scenarios.toml>] [--known-dir <known-dir>]
conformance-judge report-info <report.json>
conformance-judge report-info --batch <report.json>...
conformance-judge matrix [--scenarios <file>] <report.json>...
conformance-judge scenario-list [--scenarios <scenarios.toml>]
conformance-judge validate-report [--format text|tsv|md]
                          [--scenarios <scenarios.toml>] [--known-dir <known-dir>]
                          [--label <label>]... [--invalid-label <label>
                          --invalid-reason <reason>]... [--] <report.json>...
conformance-judge host-run < run.json
conformance-judge write-state <report.json> < state.json
conformance-judge device-crash <reason>
conformance-judge validate [--scenarios <scenarios.toml>] [--known-dir <known-dir>]
```

Defaults resolve to `tests/conformance/scenarios.toml` and
`tests/conformance/known` under the repository root. Exit codes are 0 (no new
failure or regression), 1 (any `NEW-FAIL`, `NEW-SKIP` or `REGRESSION`; this
takes precedence over `REGRESSION?`) and 2 (input problem or only
`REGRESSION?`). A report with no results, or whose `filter` matches no
scenario, exits 2. Text verdict lines and exit codes are the contract;
JSON output and combined reports are equivalent JSON values, but object key
order is not significant.

Per scenario, the first matching verdict wins:

- `KNOWN`: failing and listed in the known-failure list with `expect=FAIL`.
- `NEW-FAIL`: failing, a broken/missing budget metric, or a scenario declared
  in `scenarios.toml` that is absent from an unfiltered report.
- `FIXED`: listed as `FAIL`/`SKIP` in the known list and now passing.
- `NEW-SKIP`: skipped now, passing in the baseline, and not listed as `SKIP`.
- `REGRESSION`: passes but a tracked metric is worse than the baseline beyond
  `regress_pct`, or `min(max(regress_pct, 2 x baseline spread), spread_cap_pct)`
  with a spread block. `spread_cap_pct` is an optional tracked-rule key in
  `scenarios.toml` and defaults to 30%; when it lowers the tolerance the reason
  text says `tolerance capped at X%`.
- `REGRESSION?`: a tracked regression that is unconfirmed because of a single
  run (`--single-run`), thermal throttling or a `performance_mode` mismatch.
- `PASS`: every other passing row.
- `SKIP`: skipped and not `NEW-SKIP`.
- `NOT-RUN`: declared in `scenarios.toml` but absent from a report whose
  `filter` is set; it does not affect the exit code.

`--single-run` marks a tracked-metric regression as `REGRESSION?` (exit 2)
with `single run: rerun with --repeat 3 to confirm` while budget failures stay
`NEW-FAIL` (exit 1). Charging differences are informational WARN lines only:
only a `performance_mode` mismatch with the baseline or thermal throttling
turns a tracked regression into `REGRESSION?`. An `injected=<name>` field in
the report's state sidecar (or the report itself) labels every verdict and
counts line with `[injected=<name>]` and is carried in `--json`; an injected
report passed as `--baseline` exits 2. Both `compare` and `judge-run` reject
mismatched baseline device keys. `combine` and `judge-run` also reject repeats
from different device keys.

`scripts/testlab.py` builds the binary on demand with
`cargo build -p conformance --release --locked` (in the `crates` workspace,
where `doctor` reports it). `compare`/`rejudge` forward the binary's output
unchanged, `combine` writes the combined report for `run --device --repeat N`,
`judge-run` returns the verdict rows, warnings, state diff and spread lines
for a device run, and `report-info`, `scenario-list` and `validate` serve the
runner's metadata and input checks. `validate-report` checks tester reports for
a pasteable verdict block or a validation-page row (see
`peanuts-docs/development/testlab.md`); it exits 0 for `OK` or `ATTENTION`-only
reports, 1 for any `NEW-FAIL`, `NEW-SKIP` or `REGRESSION`, and 2 for invalid input.
`--invalid-label`/`--invalid-reason` add an `INVALID` block for an input that
could not be read before judging (for example a corrupt zip found by the Python
front end); the text block is fenced, printed field values are capped at 200
characters, and `--format md` prints the nine validation-page columns.

For large directories, `matrix` and `report-info --batch` accept `--paths-stdin`
in place of positional paths, reading a JSON array of filenames.
The matrix accepts files in chronological order. The last report per device,
RAM class, simulation mode and injection wins. Testlab expands directories and
orders files by modification time and name before calling the judge.

`report-info` includes the optional state sidecar as `state`. Batch mode returns
one object per input in order, with an `error` field for unreadable reports.
Single-file mode still exits 2 on invalid input.

`host-run` accepts either `{"host":{"rows":[["PASS","step","ok"]],"flaky":0}}`
or `{"desktop":{"report":"report.json","code":0,"tail":""}}` on stdin.
It returns formatted lines, counts and failed IDs for the whole run.
`write-state` reads device state from stdin and returns the written sidecar
path as a JSON string.

## Library

The device runner uses the formatted `lines` and `counts` returned by
`judge-run` or, for a crash without a report, by `device-crash`.

The library exposes the report model, scenario and known-failure loaders,
state sidecar helpers, `judge_report`, `judge_repeated_reports`,
`combine_reports` and `spread_lines_for`. The library never prints: warnings
go to a caller-provided `WarningSink`, and only the binary writes to
stdout/stderr.

## Checks

```sh
cargo test --manifest-path crates/Cargo.toml -p conformance --locked
cargo clippy --manifest-path crates/Cargo.toml -p conformance --all-targets -- -D warnings
cargo fmt --manifest-path crates/Cargo.toml -p conformance -- --check
```

The integration tests read the committed baselines under
`tests/conformance/baselines/` and build their variants in code. `tests/golden.rs`
replays the CLI, combine and repeated-judge cases against expected outputs in
`tests/golden/{compare,rejudge,combine,repeated}.json` (exit code, stdout and
stderr byte for byte; run with `UPDATE_GOLDEN=1` to refresh them). The golden
reports are reduced to the fields the judge and combiner read so the fixtures
stay reviewable. `device_limits_match_scenarios_toml` in `tests/judging.rs` extracts
each numeric limit of the suite's checks (`rt-vk-backend` `src/diag/host/conformance/`) and compares it with the matching
`scenarios.toml` budget, so a drift between the device checks and the off-device
budgets fails the test.

## Replay corpus

`corpus-times` reads JSON pairs of CPU and GPU milliseconds on stdin, one
pair per fresh process. Nonpositive GPU readings are unavailable.
`corpus` reads a `peanuts-corpus/1` report on stdin and returns JSON with
`verdicts`, `markdown` and the gate's `exit_code`. Invalid or incomplete
reports exit with code 2. Older reports without a frame list can only be
checked against the frames present in their results.

`testlab.py corpus judge` uses the saved baseline, spread limit and expected
failures. Missing settings default to `old`, 3 percent and no expected failures.
Use `--baseline`, `--max-spread`, `--max-slower` or repeated `--expect-fail` to
replace a setting. `--max-slower` fails a frame whose GPU time is that many percent
above the baseline's. Where one of the two spreads is as large as the difference, or
a time is missing, the verdict is `NOISY`, which fails the run too: replay it again.
Without the flag the difference is only reported.
Use `--no-expect-fail` to clear the saved list.
