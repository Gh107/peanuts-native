# archive

`c-reference/` holds C that has moved to Rust, each file at the path it had (`engine/gfx/hle_nv.c` is `archive/c-reference/engine/gfx/hle_nv.c`). It is there to look things up until the Rust core is stable, and counts as gone:

- It is not built, and nothing in `app/`, `engine/` or `crates/*/src` includes, compiles or names it. Only a test that compares the Rust with the C it came from may read it.
- It is not kept up: no fixes, no renames, no new code. What is wrong is fixed in the Rust.
- `crates/` in it holds the Rust that only such C linked: the importer's `extern "C"` object, which `tests/old_importer.py` builds with it.
- A file comes here in the commit that takes it out of the build (`git mv`), with the hand-written headers only it used. A comparison test reads it here and keeps no second copy.
- The guards and the counts of C leave it out.
- When the Rust core is stable, the folder can go as a whole.
