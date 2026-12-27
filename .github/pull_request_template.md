## Summary

- What problem does this pull request solve, or what capability does it add?

## Layer & Scope

Check the single primary layer this PR belongs to (do not mix `games/` profiles with `crates/` or `engine/` core changes in the same PR):

- [ ] Core runtime / GPU HAL / Rust crates (`crates/`, `engine/`)
- [ ] Android app / UI / build bridge (`app/`)
- [ ] Packer tools / pipeline (`packer/`)
- [ ] Game profile (`games/<title ID>/`)
- [ ] Documentation / CI / scripts (`peanuts-docs/`, `scripts/`, `.github/`)

## Verification

- [ ] `python3 scripts/rust_core_gate.py` passed locally (for core / Rust / FFI / HAL changes)
- [ ] Conformance APK (`Standard` + `Simulated Mali`) or affected unit/docs tests passed
- Hardware tested on (device, GPU, driver):
- Changes not yet verified on target hardware are stated explicitly with "should".

## Conformance evidence

<!-- Encouraged, not required, for engine, HAL and conformance changes: run `python3 scripts/testlab.py run --level 0` (add `--level 1` for the full local suite). For fallback or device-path changes, run `python3 scripts/testlab.py run --device <serial>` (add `--sim-mali` for the simulated Mali path); device runs default to `--repeat 3` (medians and spread), and `--repeat 1` is a quick check whose tracked-metric regression is `REGRESSION?` exit 2 and must be confirmed with `--repeat 3`. Injected reports print `[injected=<name>]` and cannot be baselines. Paste the final counts line and attach the report JSON from build/testlab/reports/. When you have a report, also paste the `overall:` line of `python3 scripts/testlab.py validate-report <report>` (example: [testlab.md](../peanuts-docs/development/testlab.md#validate-tester-reports)). -->
- `run --level` counts: <!-- counts: KNOWN=... NEW-FAIL=... ... -->
- `run --device` counts: <!-- counts: KNOWN=... NEW-FAIL=... ... -->
- Report JSON: <!-- attached -->
- `python3 scripts/testlab.py validate-report <report or zip>` overall: <!-- overall: OK | ATTENTION (...) | INVALID (...) -->

## Architecture Checklist

- [ ] Zero game title IDs, build IDs, or per-game branches added to `crates/` or shared `engine/` code
- [ ] Zero raw `getenv()` / `VKA_ENV*` calls added to rendering, audio, or host hot paths
- [ ] New runtime or packer subsystems live under `crates/` rather than new C files
- [ ] Copyright headers use only maintainer identities (`davdxpx` / `igawa6`), LF line endings, and zero AI attribution
