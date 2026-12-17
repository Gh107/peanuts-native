# shader-split

Finds every shader a game ships (BNSH and the other containers, inside SARC and Zstandard files and in `main`), removes the copies by content hash and writes the package and `shader_map.tsv` the shader chain reads, streaming from the dump.

| | |
|---|---|
| Layer | `build` ([`scripts/check_crate_layers.py`](../../scripts/check_crate_layers.py)) |
| Builds as | rlib |
| C header | none (the phone reaches it through [android-pack-jni](../android-pack-jni/README.md)) |
| Takes the place of | `packer/shader_split.py` |
| More | [build-engine.md](../../peanuts-docs/development/core/build-engine.md) |

## Tests

```sh
cargo test --manifest-path crates/Cargo.toml -p shader-split --locked
cargo test --manifest-path crates/Cargo.toml -p golden --locked --test shader_split_parity
```

Every crate also passes `python3 scripts/rust_core_gate.py` (fmt, clippy with `-D warnings`, the whole workspace's tests, the layer and header checks).

## Credits

The Rust foundation was designed and built by davdxpx, one crate and one C header at a time. Its formats and algorithms are refactored from `packer/shader_split.py`, which came with Banana Native (by moceure, built on seedds' nxnative) and was extended by igawa6 (about a quarter of its lines on upstream) and other contributors.
