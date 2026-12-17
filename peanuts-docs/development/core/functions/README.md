# Function ledger

When a change removes from a C source under the line ratchet (`scripts/c_subsystem_baseline.json`) a function that no other C
source takes over, or a conditional branch that names a GPU driver or reads a switch, it adds a row to
`<source path>.tsv` here (for `engine/gfx/vk_android/vka_tex.c`: `engine/gfx/vk_android/vka_tex.c.tsv`): where the behaviour
went, or why it is gone.

- **Function:** defined in the source before, not after, and no C source that did not define it before defines it now (a
  function moved to another C file is not removed; a static copy that was already elsewhere does not count as taking it over).
  Functions inside C++ namespaces count.
- **Branch:** an `if`, `else if`, `case` or `#if`/`#ifdef`/`#ifndef`/`#elif` whose condition holds a driver name, `hal->`,
  `vka_hal_*`, `driver_id`, `vendor_id`, `getenv`, `pn_env_get*`, `*_CFG_GET`, `*LIVE_*` or a `DM_` name, also inside a string
  (`strcmp(key, "DM_X")`). Conditions compare without whitespace and without a leading `else`, and are counted: dropping one of
  two equal branches is a removal, moving a branch into another changed C file is not. `while`, `switch (...)` heads and `?:`
  are not branches here.

| Column | Content |
|---|---|
| `kind` | `function` or `branch` |
| `name` | the function, or the branch's condition |
| `function` | for a branch: the function it was in |
| `commit` | the commit that removed it |
| `fate` | `moved`, `gone`, or `open` until it is filled |
| `where` | for `moved`: the Rust function, `crates/<crate>/src/<file>.rs::<fn>` |
| `test` | for `moved`: the test that keeps the behaviour, a `#[test]` fn `crates/.../<file>.rs::<fn>` or `tests/<file>.py::<Class.test>` |
| `why` | for `gone`: `dead: ...` (no caller left, by call analysis) or `replaced by ...` |

Against a base (`--base`, in CI the pull request's base or the commit a push replaced):

- everything removed since the base has its row;
- no row goes, and a row filled at the base stays filled;
- a new row is filled in the same change. Only a change of `BACKFILL` (`<first> <last>`, maintainers only) brings open rows:
  the rows for removals in `first..last` were written afterwards and stay open until their owners fill them.

```sh
python scripts/check_function_ledger.py                     # check every row
python scripts/check_function_ledger.py --base origin/dev   # also against the merge base
python scripts/check_function_ledger.py --update --base REV # write the missing rows, open, with the commit that removed each
```

A `moved` row fails when its Rust function or its test is renamed or deleted: the ledger follows the code.
