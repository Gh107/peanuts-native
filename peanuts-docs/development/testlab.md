# Testlab

`scripts/testlab.py` is the local check for the repository and the conformance reports. It runs on an x86_64 Linux
checkout.

## Doctor

`python3 scripts/testlab.py doctor` lists each capability as `OK`, `MISSING` or `WARN` with a fix hint. It exits 0
when levels 0 and 1 can run and 2 otherwise.

## Host test levels

`python3 scripts/testlab.py run --level 0` is the fast check: the testlab unit tests, the no-new-C,
copyright, game-ID, core-purity, hotpath, reflection and CRLF guards, the conformance scenarios and
known-file validation, and `scripts/core_v2_gate.py` when that script is present.

`python3 scripts/testlab.py run --level 1` adds Rust formatting, tests and clippy, the `tests/test_*.py` loop, the
importer ctest and runtime profile checks. It needs a Python interpreter with the `capstone` and `lz4` modules for
the Rust golden parity tests: set `TESTLAB_PYTHON=/path/to/python3` to an interpreter that has both, or create
`.venv` with `python3 -m venv .venv && .venv/bin/pip install capstone lz4`. Without one the run exits 2 as an
environment problem, and `doctor` reports the missing interpreter. Known failures live in
`tests/testlab/host-known.tsv`. A machine-specific failure can be recorded in an untracked
`build/testlab/host-known.local.tsv` with the same four columns; the two files are merged at run time. An entry
that now passes is reported as `FIXED` and removed from the list.

## Conformance reports

`python3 scripts/testlab.py compare <report.json> [--baseline <report.json>]` judges a saved
`peanuts-conformance/2` report, optionally against a baseline. `python3 scripts/testlab.py rejudge <report.json> ...`
judges reports without a baseline. The verdict table, exit codes and the scenario budgets are in
[crates/conformance/README.md](../../crates/conformance/README.md) and `tests/conformance/scenarios.toml`.

Every run prints one `VERDICT  name  reason` line per step or scenario, a `logs:` line and a final `counts:` line.
Exit codes are 0 for a clean run, 1 for a new failure or regression and 2 for an environment or input problem. A fix
comes with a test that failed before it and passes after it.
