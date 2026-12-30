# tests

The repository's Python tests: the app's features checked against its sources (with the JVM halves in `app/src/jvmtest/`, skipped
without a JDK), the scripts, the kits and tables, the release lists, and rules that span many files. `fixtures/` holds their small
sample data: profiles, a smoke route, SPIR-V modules. No game files.

## Which test goes where

| Folder | What it tests | How to run it |
|---|---|---|
| `tests/` | the Peanuts parts of the app and the engine, `scripts/`, `kits/`, `release/`, repository-wide rules | `python3 -m unittest discover -s tests` |
| `packer/tests/` | the tools of `packer/`, the launcher's older tests (`test_android_*.py`, most of them compile and run its Java) and the docs check (`test_docs.py`) | `DM_GAME=<title ID> python3 -m unittest discover -s packer/tests` |
| `engine/host/tests/` | the host's C code, as C unit tests (`t_*.c`) | on Linux by name: `make -C engine/host/tests GAME=<title ID> build/t_android_<name>`, then run it ([engine/host/README.md, Tests](../engine/host/README.md#tests)) |
| `engine/gfx/tests/` | the graphics code's C unit tests | `make -C engine/gfx/tests GAME=<title ID> run` |
| `engine/mods/<name>/tests/` | one mod library's C unit tests | `make -C engine/mods/<name>/tests run` |
| `tests/native/import/` | the importer's C tests, over the Rust importer | `python3 tests/test_importer_old_c.py`, `test_import_resume.py`, `test_extract_exefs.py`, `test_nsp_mount.py` |

The two Python folders keep the tests each had before the repository move, so the tests of one script can sit in either
(`pack_android.py`'s are in `packer/tests/`, `peanuts_build.py`'s here). A new test goes beside the existing tests of the code it
checks; code with no tests yet: C code gets a C unit test in its own `tests/` folder, Python in `packer/` gets one in
`packer/tests/`, anything else one here.

## Rules

- **Each file here runs on its own.** CI runs every `tests/test_*.py` as `python tests/test_<name>.py`, so a file ends with
  `if __name__ == '__main__': unittest.main()`, or CI runs none of its tests. Every failure here fails the pull request.
- **`packer/tests/` is held against the merge-base**: `scripts/pr_checks.sh` fails a pull request only on a failure its base does
  not have (the ten that read the large tables also run on their own, in `.github/workflows/peanuts.yml`). Of the C tests, CI runs the importer's (`tests/native/import/`), the CTGP library's through `tests/test_ctgp_cups_local.py`, and some host tests that
  Python tests here build and run (`test_guest_layout_old_c.py` runs `t_guest_layout.c`, and others); run the others yourself and say so in the pull request.
- **A test that reads a game's large tables** calls `tables.need()`, which skips it when the store lacks them, and fails it
  with `PN_TABLES_REQUIRED=1`, as CI sets it. Run `python3 scripts/tables.py get` first
  ([tables.md](../peanuts-docs/development/tables.md#tests)).
- No game files, keys or anything extracted from a game in `fixtures/` ([AGENTS.md, Rules](../AGENTS.md#rules)).

Which checks a change needs, by what it touches:
[06-dev-loop.md, Before you open a pull request](../peanuts-docs/agents/06-dev-loop.md#7-before-you-open-a-pull-request).
